use gpui::{Context, Div, FocusHandle, Keystroke, Role, Subscription, Window, div, prelude::*, px};

use gpui_component::tooltip::Tooltip;

use crate::{
    Workbench,
    settings_live::hotkeys::{self, Status},
    ui::{Theme, col, row},
};

use super::controls::{
    PillTone, card, first_group_head, ghost_btn_small, group_head, kbd_combo, page_header,
    setting_row, status_pill, switch_btn,
};

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum ShortcutGroup {
    General,
    Sessions,
    Composer,
    Terminal,
    Git,
}

impl ShortcutGroup {
    const ALL: &[Self] = &[
        Self::General,
        Self::Sessions,
        Self::Composer,
        Self::Terminal,
        Self::Git,
    ];

    fn title(self, t: Theme) -> &'static str {
        match self {
            Self::General => t.setting("shortcuts.groups.general"),
            Self::Sessions => t.setting("shortcuts.groups.sessions"),
            Self::Composer => t.setting("shortcuts.groups.composer"),
            Self::Terminal => t.setting("shortcuts.groups.terminal"),
            Self::Git => t.setting("shortcuts.groups.git"),
        }
    }
}

#[derive(Copy, Clone)]
pub(crate) struct ShortcutDef {
    pub row_id: &'static str,
    pub group: ShortcutGroup,
    pub en_title: &'static str,
    pub zh_title: &'static str,
    pub en_desc: &'static str,
    pub zh_desc: &'static str,
    pub default_combo: &'static str,
}

pub(crate) const SHORTCUT_COUNT: usize = 20;

pub(crate) const SHORTCUT_DEFS: [ShortcutDef; SHORTCUT_COUNT] =
    include!(concat!(env!("OUT_DIR"), "/shortcuts.rs"));

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum RecordingTarget {
    GlobalToggle,
    CaptureArea,
    Item(usize),
}

const RESERVED_SHORTCUTS: &[(&str, &str)] =
    include!(concat!(env!("OUT_DIR"), "/reserved_shortcuts.rs"));

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Conflict {
    Custom(usize),
    Builtin(&'static str),
    Global,
    CaptureArea,
    Stop,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ShortcutError {
    MissingModifier,
    Unsupported,
    ReservedSystem,
    Conflict(Conflict),
}

pub(crate) struct ShortcutsState {
    global_toggle: Option<String>,
    capture_area: Option<String>,
    capture_area_global: bool,
    stop: Option<global_hotkey::hotkey::HotKey>,
    pub(crate) bindings: [String; SHORTCUT_COUNT],
    pub(crate) recording: Option<RecordingTarget>,
    error: Option<ShortcutError>,
    recording_blur: Option<Subscription>,
}

impl Default for ShortcutsState {
    fn default() -> Self {
        Self {
            global_toggle: None,
            capture_area: None,
            capture_area_global: false,
            stop: None,
            bindings: SHORTCUT_DEFS.map(|def| def.default_combo.to_owned()),
            recording: None,
            error: None,
            recording_blur: None,
        }
    }
}

impl ShortcutsState {
    pub(crate) fn global_toggle(&self) -> Option<&str> {
        self.global_toggle.as_deref()
    }

    pub(crate) fn set_global_toggle(&mut self, value: &str) {
        self.global_toggle = (!value.is_empty()).then(|| value.to_owned());
    }

    pub(crate) fn capture_area(&self) -> Option<&str> {
        self.capture_area.as_deref()
    }

    pub(crate) fn set_capture_area(&mut self, value: &str) {
        self.capture_area = (!value.is_empty()).then(|| value.to_owned());
    }

    pub(crate) fn capture_area_global(&self) -> bool {
        self.capture_area_global
    }

    pub(crate) fn set_capture_area_global(&mut self, enabled: bool) {
        self.capture_area_global = enabled;
    }

    pub(crate) fn binding(&self, id: &str) -> &str {
        let index = SHORTCUT_DEFS
            .iter()
            .position(|d| d.row_id == id)
            .expect("registered shortcut");
        &self.bindings[index]
    }

    pub(crate) fn label(&self, id: &str) -> String {
        formatted_combo(self.binding(id))
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn recording_conflicts_with(&self, action: &str) -> bool {
        self.recording.is_some()
            && matches!(self.error, Some(ShortcutError::Conflict(Conflict::Builtin(id))) if id == action)
    }

    fn customized_count(&self, live: bool) -> usize {
        self.bindings
            .iter()
            .zip(SHORTCUT_DEFS)
            .filter(|(binding, def)| {
                (!live || super::live_shortcut(def.row_id))
                    && !combos_equivalent(binding, def.default_combo)
            })
            .count()
    }

    pub(super) fn cancel_recording(&mut self) {
        self.recording = None;
        self.error = None;
        self.recording_blur = None;
    }

    fn toggle_recording(
        &mut self,
        target: RecordingTarget,
        handle: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) {
        let cancel = self.recording == Some(target);
        self.cancel_recording();
        if !cancel {
            self.recording = Some(target);
            handle.focus(window, cx);
            self.recording_blur = Some(cx.on_blur(handle, window, move |this, _, cx| {
                if this.settings.shortcuts.recording == Some(target) {
                    this.settings.shortcuts.cancel_recording();
                    cx.notify();
                }
            }));
        }
        cx.notify();
    }

    fn reset_all(&mut self, live: bool) {
        // The global hotkey is independent of the app shortcut overrides.
        self.cancel_recording();
        for (binding, def) in self.bindings.iter_mut().zip(SHORTCUT_DEFS) {
            if !live || super::live_shortcut(def.row_id) {
                *binding = def.default_combo.to_owned();
            }
        }
    }

    fn reset_one(&mut self, target: RecordingTarget) {
        self.cancel_recording();
        match target {
            RecordingTarget::GlobalToggle => self.set_global_toggle(""),
            RecordingTarget::CaptureArea => self.set_capture_area(""),
            RecordingTarget::Item(index) => {
                self.bindings[index] = SHORTCUT_DEFS[index].default_combo.to_owned()
            }
        }
    }

    fn find_conflict(&self, target: RecordingTarget, candidate: &str) -> Option<Conflict> {
        self.find_conflict_on(target, candidate, cfg!(target_os = "macos"))
    }

    fn find_conflict_on(
        &self,
        target: RecordingTarget,
        candidate: &str,
        include_capture_area: bool,
    ) -> Option<Conflict> {
        if let Some((index, _)) = self.bindings.iter().enumerate().find(|(i, existing)| {
            target != RecordingTarget::Item(*i) && combos_equivalent(existing, candidate)
        }) {
            return Some(Conflict::Custom(index));
        }
        if let Some(&(action, _)) = RESERVED_SHORTCUTS
            .iter()
            .find(|(_, keys)| combos_equivalent(keys, candidate))
        {
            return Some(Conflict::Builtin(action));
        }
        if self
            .stop
            .is_some_and(|stop| hotkeys::key(candidate) == Some(stop))
        {
            return Some(Conflict::Stop);
        }
        if target != RecordingTarget::GlobalToggle
            && self
                .global_toggle
                .as_deref()
                .is_some_and(|global| combos_equivalent(global, candidate))
        {
            return Some(Conflict::Global);
        }
        if include_capture_area
            && target != RecordingTarget::CaptureArea
            && self
                .capture_area
                .as_deref()
                .is_some_and(|capture| combos_equivalent(capture, candidate))
        {
            return Some(Conflict::CaptureArea);
        }
        None
    }

    fn record(&mut self, stroke: &Keystroke) {
        let Some(target) = self.recording else { return };
        if stroke.key == "escape" && !stroke.modifiers.modified() {
            self.cancel_recording();
            return;
        }
        let combo = match recorded_combo(stroke, target) {
            Ok(Some(combo)) => combo,
            Ok(None) => return,
            Err(error) => {
                self.error = Some(error);
                return;
            }
        };
        if let Some(conflict) = self.find_conflict(target, &combo) {
            self.error = Some(ShortcutError::Conflict(conflict));
            return;
        }
        match target {
            RecordingTarget::GlobalToggle => self.set_global_toggle(&combo),
            RecordingTarget::CaptureArea => self.set_capture_area(&combo),
            RecordingTarget::Item(index) => {
                let default = SHORTCUT_DEFS[index].default_combo;
                self.bindings[index] = if combos_equivalent(&combo, default) {
                    default.to_owned()
                } else {
                    combo
                };
            }
        }
        self.cancel_recording();
    }
}

fn split_combo_tokens(combo: &str) -> Vec<&str> {
    let trimmed = combo.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut tokens = Vec::new();
    let bytes = trimmed.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'+' && i > start && i + 1 < bytes.len() {
            tokens.push(&trimmed[start..i]);
            start = i + 1;
        }
        i += 1;
    }
    tokens.push(&trimmed[start..]);
    tokens
}

fn combos_equivalent(a: &str, b: &str) -> bool {
    // Both sources use the canonical modifier order from shared/shortcuts.ts.
    fn control_suffix(binding: &str) -> Option<&str> {
        binding
            .strip_prefix("Mod+")
            .or_else(|| binding.strip_prefix("Ctrl+"))
    }
    a == b
        || (!cfg!(target_os = "macos")
            && control_suffix(a)
                .zip(control_suffix(b))
                .is_some_and(|(a, b)| a == b))
}

pub(crate) fn combo_to_caps(combo: &str) -> Vec<String> {
    platform_caps(combo, cfg!(target_os = "macos"))
}

fn formatted_combo(combo: &str) -> String {
    combo_to_caps(combo).join(if cfg!(target_os = "macos") { "" } else { "+" })
}

// The persisted form is platform-independent. Mirror shortcutKeyCapsForPlatform
// for both the recorder and its default-key tooltip.
fn platform_caps(combo: &str, mac: bool) -> Vec<String> {
    let mut tokens = split_combo_tokens(combo);
    if mac {
        tokens.sort_by_key(|token| match *token {
            "Ctrl" => 0,
            "Alt" => 1,
            "Shift" => 2,
            "Mod" | "Super" => 3,
            _ => 4,
        });
    }
    let mut out = Vec::with_capacity(tokens.len());
    for token in tokens {
        let cap = match token {
            "Mod" | "Super" if mac => "⌘",
            "Ctrl" if mac => "⌃",
            "Alt" if mac => "⌥",
            "Shift" if mac => "⇧",
            "Enter" if mac => "↩",
            "Backspace" if mac => "⌫",
            "Delete" if mac => "⌦",
            "Tab" if mac => "⇥",
            "Mod" => "Ctrl",
            "Super" => "Win",
            "Up" => "↑",
            "Down" => "↓",
            "Left" => "←",
            "Right" => "→",
            other => other,
        };
        if !matches!(cap, "Ctrl" | "⌘") || !out.iter().any(|existing: &String| existing == cap) {
            out.push(cap.to_owned());
        }
    }
    out
}

fn recorded_combo(
    stroke: &Keystroke,
    target: RecordingTarget,
) -> Result<Option<String>, ShortcutError> {
    let (mods, key) = crate::keys::shortcut_parts(stroke);
    let lower = key.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "shift"
            | "control"
            | "ctrl"
            | "alt"
            | "platform"
            | "super"
            | "cmd"
            | "win"
            | "meta"
            | "os"
            | "fn"
            | "fnlock"
            | "capslock"
            | "altgraph"
    ) {
        return Ok(None);
    }

    let mac = cfg!(target_os = "macos");
    if crate::keys::is_ime_preedit(stroke) || (!mac && mods.platform) {
        return Err(ShortcutError::Unsupported);
    }
    let key = normalize_key_label(&lower).ok_or(ShortcutError::Unsupported)?;
    let is_function = key.starts_with('F') && key.len() > 1;
    if !mods.platform
        && !mods.control
        && !mods.alt
        && (!is_function
            || matches!(
                target,
                RecordingTarget::GlobalToggle | RecordingTarget::CaptureArea
            ))
    {
        return Err(ShortcutError::MissingModifier);
    }
    let primary = if mac { mods.platform } else { mods.control };
    if !(mac && mods.control) && is_reserved_system_combo(primary, mods.alt, mods.shift, &key) {
        return Err(ShortcutError::ReservedSystem);
    }

    let mut combo = String::new();
    for (modifier, pressed) in [
        ("Mod+", primary),
        ("Ctrl+", mac && mods.control),
        ("Alt+", mods.alt),
        ("Shift+", mods.shift),
    ] {
        if pressed {
            combo.push_str(modifier);
        }
    }
    combo.push_str(&key);
    Ok(Some(combo))
}

fn normalize_key_label(lower: &str) -> Option<String> {
    let key = match lower {
        " " | "space" => "Space",
        "tab" => "Tab",
        "enter" | "return" => "Enter",
        "backspace" => "Backspace",
        "del" | "delete" => "Delete",
        "up" | "arrowup" => "Up",
        "down" | "arrowdown" => "Down",
        "left" | "arrowleft" => "Left",
        "right" | "arrowright" => "Right",
        "pageup" => "PageUp",
        "pagedown" => "PageDown",
        "home" => "Home",
        "end" => "End",
        "," | "comma" | "<" => ",",
        "." | "period" | ">" => ".",
        "/" | "slash" | "?" => "/",
        ";" | "semicolon" | ":" => ";",
        "'" | "quote" | "\"" => "'",
        "[" | "bracketleft" | "{" => "[",
        "]" | "bracketright" | "}" => "]",
        "\\" | "backslash" | "|" => "\\",
        "`" | "backquote" | "~" => "`",
        "-" | "minus" | "_" => "-",
        "=" | "equal" | "+" => "=",
        s if s.len() == 1 && s.as_bytes()[0].is_ascii_alphanumeric() => s,
        s if s.strip_prefix('f').is_some_and(|n| {
            !n.starts_with('0') && n.parse::<u8>().is_ok_and(|n| (1..=12).contains(&n))
        }) =>
        {
            s
        }
        _ => return None,
    };
    Some(if key == lower {
        key.to_ascii_uppercase()
    } else {
        key.to_owned()
    })
}

fn is_reserved_system_combo(primary_mod: bool, alt: bool, shift: bool, key: &str) -> bool {
    if primary_mod && !alt && !shift && matches!(key, "C" | "V" | "X" | "A" | "Z" | "Q") {
        return true;
    }
    if primary_mod && !alt && shift && key == "Z" {
        return true;
    }
    if !primary_mod && alt && !shift && key == "F4" {
        return true;
    }
    if cfg!(target_os = "macos")
        && primary_mod
        && !shift
        && ((!alt && matches!(key, "H" | "M")) || (alt && key == "H"))
    {
        return true;
    }
    false
}

pub(crate) fn render_shortcuts_page(
    this: &mut Workbench,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    this.settings.shortcuts.stop = hotkeys::key(this.configured_stop_shortcut());
    let state = &this.settings.shortcuts;
    let handles = window.use_state(cx, |_, cx| {
        std::array::from_fn::<_, { SHORTCUT_COUNT + 2 }, _>(|_| cx.focus_handle().tab_stop(true))
    });
    let handles = handles.read(cx).clone();
    let mut flashed = this.settings.row_state();
    if flashed.reveal_scroll.borrow().is_some() && flashed.flashed.is_none() {
        flashed.focused = handles
            .iter()
            .position(|handle| handle.is_focused(window))
            .map(|index| {
                if index == SHORTCUT_COUNT {
                    "shortcut-global-toggle"
                } else if index == SHORTCUT_COUNT + 1 {
                    "shortcut-captureArea"
                } else {
                    SHORTCUT_DEFS[index].row_id
                }
            });
    }
    let live = this.live.is_some();
    let count = state.customized_count(live);
    let reset_label = t.setting("shortcuts.resetAll");
    let reset = if count == 0 {
        super::controls::disabled_secondary_btn_small(t, "shortcuts-reset-all", reset_label)
    } else {
        super::controls::secondary_btn_small(
            t,
            "shortcuts-reset-all",
            reset_label,
            None,
            cx,
            |this, _, cx| {
                this.settings.shortcuts.reset_all(this.live.is_some());
                cx.notify();
            },
        )
    };
    let guide = match count {
        0 => t.setting("shortcuts.recordGuide").to_owned(),
        1 => t
            .setting("shortcuts.customizedCount_one")
            .replace("{{count}}", "1"),
        n => t
            .setting("shortcuts.customizedCount_other")
            .replace("{{count}}", &n.to_string()),
    };

    let (global, warning) = recorder(
        t,
        state,
        RecordingTarget::GlobalToggle,
        &handles[SHORTCUT_COUNT],
        this.live_settings.hotkeys.window_status(),
        cx,
    );
    let mut root = col()
        .child(page_header(
            t,
            t.setting("sections.shortcuts"),
            t.setting("pages.shortcuts"),
        ))
        .child(first_group_head(
            t,
            t.setting("shortcuts.groups.global"),
            None,
            None,
            Some(t.setting("shortcuts.global.groupDescription")),
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "shortcut-global-toggle",
                    flashed,
                    true,
                    global_title(t),
                    Some(t.setting("shortcuts.items.toggleWindow.description")),
                    global,
                ))
                .children(warning),
        )
        .when(hotkeys::wayland() && state.global_toggle.is_none(), |el| {
            el.child(
                div()
                    .mt(px(8.))
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(t.setting("shortcuts.global.waylandHint")),
            )
        });
    if cfg!(target_os = "macos") {
        let (capture_control, capture_warning) = recorder(
            t,
            state,
            RecordingTarget::CaptureArea,
            &handles[SHORTCUT_COUNT + 1],
            this.live_settings.hotkeys.capture_area_status(),
            cx,
        );
        let bg_switch = switch_btn(
            t,
            "shortcut-captureAreaGlobal-switch",
            state.capture_area_global(),
            state.capture_area().is_none(),
            cx,
            |this, _, cx| {
                let next = !this.settings.shortcuts.capture_area_global();
                this.settings.shortcuts.set_capture_area_global(next);
                this.sync_live_settings(cx);
                cx.notify();
            },
        );
        root = root
            .child(group_head(
                t,
                t.setting("shortcuts.groups.captureArea"),
                None,
                None,
                None,
            ))
            .child(
                card(t, false)
                    .child(setting_row(
                        t,
                        "shortcut-captureArea",
                        flashed,
                        true,
                        capture_area_title(t),
                        Some(t.setting("shortcuts.items.captureArea.description")),
                        capture_control,
                    ))
                    .children(capture_warning)
                    .child(setting_row(
                        t,
                        "shortcut-captureAreaGlobal",
                        flashed,
                        false,
                        t.setting("shortcuts.items.captureAreaGlobal.name"),
                        Some(t.setting("shortcuts.items.captureAreaGlobal.description")),
                        bg_switch,
                    )),
            );
    }
    // The section action aligns to the bottom of the guide and stacks below it
    // when the main settings container is at most 600px wide.
    let header = if flashed.narrow {
        col().items_start().gap(px(10.))
    } else {
        row().items_end().justify_between().gap(px(24.))
    };
    root = root.child(
        header
            .mt(px(36.))
            .child(
                group_head(t, ShortcutGroup::General.title(t), None, None, Some(&guide))
                    .mt(px(0.))
                    .min_w_0()
                    .max_w_full(),
            )
            .child(
                crate::ui::test_target(div(), "shortcut-all")
                    .flex_shrink_0()
                    .child(reset),
            ),
    );

    for &group in ShortcutGroup::ALL {
        if group != ShortcutGroup::General {
            root = root.child(group_head(t, group.title(t), None, None, None));
        }
        let mut rows = card(t, false);
        let mut first = true;
        for (index, def) in SHORTCUT_DEFS
            .iter()
            .enumerate()
            .filter(|(_, def)| def.group == group && (!live || super::live_shortcut(def.row_id)))
        {
            let target = RecordingTarget::Item(index);
            let (control, warning) = recorder(t, state, target, &handles[index], Status::Off, cx);
            rows = rows
                .child(setting_row(
                    t,
                    def.row_id,
                    flashed,
                    first,
                    t.tr(def.en_title, def.zh_title),
                    Some(t.tr(def.en_desc, def.zh_desc)),
                    control,
                ))
                .children(warning);
            first = false;
        }
        root = root.child(rows);
    }
    root
}

fn global_title(t: Theme) -> &'static str {
    t.setting("shortcuts.items.toggleWindow.name")
}

fn capture_area_title(t: Theme) -> &'static str {
    t.setting("shortcuts.items.captureArea.name")
}

fn recorder(
    t: Theme,
    state: &ShortcutsState,
    target: RecordingTarget,
    focus: &FocusHandle,
    status: Status,
    cx: &mut Context<Workbench>,
) -> (Div, Option<gpui::Stateful<Div>>) {
    let recording = state.recording == Some(target);
    let (id, title, combo, reset) = match target {
        RecordingTarget::GlobalToggle => (
            "rec-global",
            global_title(t),
            state.global_toggle.as_deref(),
            state
                .global_toggle
                .as_ref()
                .map(|_| t.setting("shortcuts.global.clear")),
        ),
        RecordingTarget::CaptureArea => (
            "rec-capture-area",
            capture_area_title(t),
            state.capture_area.as_deref(),
            state
                .capture_area
                .as_ref()
                .map(|_| t.setting("shortcuts.global.clear")),
        ),
        RecordingTarget::Item(index) => {
            let def = &SHORTCUT_DEFS[index];
            let combo = state.bindings[index].as_str();
            (
                def.row_id,
                t.tr(def.en_title, def.zh_title),
                Some(combo),
                (!combos_equivalent(combo, def.default_combo))
                    .then_some(t.setting("shortcuts.resetOne")),
            )
        }
    };

    let existing_conflict = combo.and_then(|binding| state.find_conflict(target, binding));
    let warning = if recording { state.error } else { None }
        .or_else(|| existing_conflict.map(ShortcutError::Conflict));
    let aria = t.setting("shortcuts.change").replace("{{name}}", title);
    let hint = if recording {
        t.setting("shortcuts.recordingHint")
    } else {
        t.setting("shortcuts.clickToRecord")
    };
    let handle = focus.clone();
    let button = crate::ui::test_target(row(), id)
        .id((id, 1usize))
        .role(Role::Button)
        .aria_label(aria)
        .aria_description(hint)
        .tooltip(move |window, cx| Tooltip::new(hint).build(window, cx))
        .track_focus(focus)
        .cursor_pointer()
        .h(px(28.))
        .px(px(6.))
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
        .capture_key_down(
            cx.listener(move |this, event: &gpui::KeyDownEvent, window, cx| {
                if this.settings.shortcuts.recording != Some(target) {
                    return;
                }
                cx.stop_propagation();
                window.prevent_default();
                if !event.is_held {
                    this.settings.shortcuts.record(&event.keystroke);
                    cx.notify();
                }
            }),
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            this.settings
                .shortcuts
                .toggle_recording(target, &handle, window, cx);
        }))
        .child(if recording {
            div().px(px(4.)).child(t.setting("shortcuts.recording"))
        } else if let Some(binding) = combo {
            kbd_combo(t, &combo_to_caps(binding))
        } else {
            div().px(px(4.)).child(t.setting("shortcuts.global.notSet"))
        });

    let control = row()
        .flex_wrap()
        .gap(px(8.))
        .when(!recording && existing_conflict.is_some(), |s| {
            s.child(status_pill(
                t,
                PillTone::Warning,
                t.setting("shortcuts.conflictBadge"),
            ))
        })
        .when(
            !recording && existing_conflict.is_none() && status != Status::Off,
            |s| {
                if status.error(t).is_some() {
                    let badge = if status == Status::Conflict {
                        t.setting("shortcuts.global.conflictBadge")
                    } else {
                        t.setting("shortcuts.global.unavailableBadge")
                    };
                    s.child(status_pill(t, PillTone::Warning, badge))
                        .child(ghost_btn_small(
                            t,
                            (id, 4usize),
                            t.setting("shortcuts.global.retry"),
                            cx,
                            move |this, _, cx| match target {
                                RecordingTarget::CaptureArea => {
                                    this.retry_capture_area_shortcut(cx);
                                }
                                _ => this.retry_window_shortcut(cx),
                            },
                        ))
                } else if hotkeys::wayland() {
                    s.child(status_pill(
                        t,
                        PillTone::Accent,
                        t.setting("shortcuts.global.waylandBadge"),
                    ))
                } else {
                    s
                }
            },
        )
        .when_some(reset.filter(|_| !recording), |s, label| {
            let focus = focus.clone();
            let hint = match target {
                RecordingTarget::GlobalToggle => {
                    t.setting("shortcuts.global.clearTitle").to_owned()
                }
                RecordingTarget::CaptureArea => {
                    t.setting("shortcuts.captureArea.clearTitle").to_owned()
                }
                RecordingTarget::Item(index) => t.setting("shortcuts.resetOneTitle").replace(
                    "{{shortcut}}",
                    &formatted_combo(SHORTCUT_DEFS[index].default_combo),
                ),
            };
            let reset = ghost_btn_small(t, (id, 2usize), label, cx, move |this, window, cx| {
                this.settings.shortcuts.reset_one(target);
                focus.focus(window, cx);
                cx.notify();
            })
            .aria_description(hint.clone())
            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx));
            #[cfg(feature = "visual-tests")]
            let reset = reset.when(id == "newSession", |button| {
                button.relative().child(
                    gpui::canvas(
                        |bounds, _, _| {
                            crate::visual_tests::record_target("shortcut-reset-new", bounds)
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
            });
            s.child(reset)
        })
        .child(button);
    let failure = warning.is_some() || status.error(t).is_some();
    let message = warning
        .map(|error| error.message(t, target))
        .or_else(|| {
            (!recording)
                .then(|| status.error(t).map(str::to_owned))
                .flatten()
        })
        .or_else(|| {
            (!recording && status == Status::Registered && hotkeys::wayland())
                .then(|| t.setting("shortcuts.global.waylandLimited").to_owned())
        })
        .map(|text| {
            div()
                .id((id, 3usize))
                .role(Role::Alert)
                .aria_label(text.clone())
                .px(px(16.))
                .pb(px(11.))
                .text_size(px(t.ui - 1.))
                .line_height(px(17.))
                .text_color(if failure {
                    t.c("danger")
                } else {
                    t.c("shell-muted")
                })
                .child(text)
        });
    (control, message)
}

fn builtin_title(t: Theme, action: &str) -> &'static str {
    match action {
        "filesSearch" => t.tr("Find file in workspace", "在工作区中查找文件"),
        "devTools" => t.tr("Toggle browser DevTools", "切换浏览器开发者工具"),
        "newBrowserTab" => t.tr("New browser tab", "新建浏览器标签页"),
        _ => include!(concat!(env!("OUT_DIR"), "/shortcut_labels.rs")),
    }
}

impl ShortcutError {
    fn message(self, t: Theme, target: RecordingTarget) -> String {
        match self {
            Self::Conflict(Conflict::Custom(index)) => {
                let def = &SHORTCUT_DEFS[index];
                return t
                    .setting("shortcuts.errors.conflictCustom")
                    .replace("{{name}}", t.tr(def.en_title, def.zh_title));
            }
            Self::Conflict(Conflict::Builtin(action)) => {
                return t
                    .setting("shortcuts.errors.conflictBuiltin")
                    .replace("{{name}}", builtin_title(t, action));
            }
            Self::Conflict(Conflict::Global) => t.setting("shortcuts.errors.conflictToggleWindow"),
            Self::Conflict(Conflict::CaptureArea) => {
                t.setting("shortcuts.errors.conflictCaptureArea")
            }
            Self::Conflict(Conflict::Stop) => t.setting("shortcuts.errors.conflictStopShortcut"),
            Self::ReservedSystem => t.setting("shortcuts.errors.reservedSystem"),
            Self::Unsupported if cfg!(target_os = "macos") => {
                t.setting("shortcuts.errors.unsupportedMac")
            }
            Self::Unsupported => t.setting("shortcuts.errors.unsupported"),
            Self::MissingModifier => match (target, cfg!(target_os = "macos")) {
                (RecordingTarget::GlobalToggle | RecordingTarget::CaptureArea, true) => {
                    t.setting("shortcuts.errors.globalMissingModifierMac")
                }
                (RecordingTarget::GlobalToggle | RecordingTarget::CaptureArea, false) => {
                    t.setting("shortcuts.errors.globalMissingModifier")
                }
                (_, true) => t.setting("shortcuts.errors.missingModifierMac"),
                (_, false) => t.setting("shortcuts.errors.missingModifier"),
            },
        }
        .to_owned()
    }
}

impl Workbench {
    pub(crate) fn computer_stop_conflict(&self, accelerator: &str) -> Option<String> {
        let t = self.theme;
        let Some(key) = hotkeys::key(accelerator) else {
            return Some(t.setting("shortcuts.errors.invalid").to_owned());
        };
        let same = |candidate: &str| hotkeys::key(candidate) == Some(key);
        let state = &self.settings.shortcuts;
        let conflict = if state.global_toggle().is_some_and(same) {
            Conflict::Global
        } else if cfg!(target_os = "macos") && state.capture_area().is_some_and(same) {
            Conflict::CaptureArea
        } else if let Some(i) = state.bindings.iter().position(|s| same(s)) {
            Conflict::Custom(i)
        } else if let Some((action, _)) = RESERVED_SHORTCUTS.iter().find(|(_, combo)| same(combo)) {
            Conflict::Builtin(action)
        } else if ["Mod+Shift+Z", "Alt+F4"].iter().any(|s| same(s))
            || (cfg!(target_os = "macos") && same("Mod+Alt+H"))
        {
            return Some(t.setting("shortcuts.errors.reservedSystem").to_owned());
        } else {
            return None;
        };
        Some(ShortcutError::Conflict(conflict).message(t, RecordingTarget::GlobalToggle))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::matches_binding;

    fn item(action: &str) -> usize {
        SHORTCUT_DEFS
            .iter()
            .position(|def| def.row_id == action)
            .unwrap()
    }

    fn primary(key: &str) -> Keystroke {
        Keystroke {
            key: key.to_owned(),
            modifiers: gpui::Modifiers {
                platform: cfg!(target_os = "macos"),
                control: !cfg!(target_os = "macos"),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn action_hints_follow_recording_and_reset() {
        let mut state = ShortcutsState::default();
        let index = SHORTCUT_DEFS
            .iter()
            .position(|d| d.row_id == "newSession")
            .unwrap();
        state.recording = Some(RecordingTarget::Item(index));
        state.record(&Keystroke::parse("alt-shift-z").unwrap());
        assert_eq!(state.binding("newSession"), "Alt+Shift+Z");
        assert_eq!(
            state.label("newSession"),
            if cfg!(target_os = "macos") {
                "⌥⇧Z"
            } else {
                "Alt+Shift+Z"
            }
        );
        state.reset_one(RecordingTarget::Item(index));
        assert_eq!(state.binding("newSession"), "Mod+N");
        assert_eq!(
            state.label("newSession"),
            if cfg!(target_os = "macos") {
                "⌘N"
            } else {
                "Ctrl+N"
            }
        );
    }

    #[test]
    fn builtin_conflicts_leave_the_binding_intact_and_allow_another_attempt() {
        let index = item("newSession");
        let target = RecordingTarget::Item(index);
        let mut state = ShortcutsState {
            recording: Some(target),
            ..Default::default()
        };
        for (key, action) in [
            ("p", "filesSearch"),
            ("w", "close"),
            ("f", "findInSession"),
            ("1", "focusPane"),
            ("9", "focusPane"),
            ("0", "resetZoom"),
            ("=", "zoomIn"),
            ("-", "zoomOut"),
            ("t", "newBrowserTab"),
        ] {
            state.record(&primary(key));
            assert_eq!(
                state.error,
                Some(ShortcutError::Conflict(Conflict::Builtin(action)))
            );
            assert_eq!(state.recording, Some(target));
            assert_eq!(state.bindings[index], "Mod+N");
        }
        state.record(&primary("q"));
        assert_eq!(state.error, Some(ShortcutError::ReservedSystem));
        state.record(&primary("k"));
        assert_eq!(
            state.error,
            Some(ShortcutError::Conflict(Conflict::Custom(item(
                "searchSessions"
            ))))
        );

        let replacement = Keystroke::parse("alt-shift-z").unwrap();
        state.record(&replacement);
        assert!(matches_binding(&replacement, &state.bindings[index]));
        assert!(!matches_binding(&primary("n"), &state.bindings[index]));
        assert_eq!(state.customized_count(false), 1);
        assert_eq!(state.recording, None);
        assert_eq!(state.error, None);
    }

    #[test]
    fn all_reserved_shortcuts_have_localized_conflict_messages() {
        let state = ShortcutsState::default();
        for &(action, keys) in RESERVED_SHORTCUTS {
            assert_eq!(
                state.find_conflict(RecordingTarget::GlobalToggle, keys),
                Some(Conflict::Builtin(action))
            );
            for zh in [false, true] {
                let theme = Theme {
                    dark: false,
                    zh,
                    ui: 13.,
                    prose: 14.,
                    reduce_motion: false,
                    reduce_transparency: false,
                };
                let name = builtin_title(theme, action);
                let message = ShortcutError::Conflict(Conflict::Builtin(action))
                    .message(theme, RecordingTarget::GlobalToggle);
                assert!(!name.is_empty() && message.contains(name));
            }
        }
    }

    #[test]
    fn emergency_accelerator_blocks_both_local_and_global_recordings() {
        let mut state = ShortcutsState {
            stop: hotkeys::key("Control+Alt+Shift+."),
            ..Default::default()
        };
        for target in [
            RecordingTarget::GlobalToggle,
            RecordingTarget::Item(item("newSession")),
        ] {
            state.recording = Some(target);
            state.record(
                &Keystroke::parse("ctrl-alt-shift-.")
                    .unwrap()
                    .with_simulated_ime(),
            );
            assert_eq!(state.error, Some(ShortcutError::Conflict(Conflict::Stop)));
            assert_eq!(state.recording, Some(target));
            state.cancel_recording();
        }
        assert_eq!(state.global_toggle(), None);
        assert_eq!(state.binding("newSession"), "Mod+N");
    }

    #[test]
    fn recording_rejects_ime_and_unsupported_keys_without_losing_the_previous_value() {
        let index = item("newSession");
        let mut state = ShortcutsState {
            recording: Some(RecordingTarget::Item(index)),
            ..Default::default()
        };
        let preedit = Keystroke {
            key: "a".to_owned(),
            ..Default::default()
        };
        assert!(preedit.is_ime_in_progress());
        state.record(&preedit);
        assert_eq!(state.error, Some(ShortcutError::Unsupported));
        state.record(&primary("f13"));
        assert_eq!(state.error, Some(ShortcutError::Unsupported));
        if !cfg!(target_os = "macos") {
            let mut win = primary("a");
            win.modifiers.control = false;
            win.modifiers.platform = true;
            state.record(&win);
            assert_eq!(state.error, Some(ShortcutError::Unsupported));
        }
        state.record(&Keystroke::parse("tab").unwrap().with_simulated_ime());
        assert_eq!(state.error, Some(ShortcutError::MissingModifier));
        state.record(&Keystroke::parse("escape").unwrap());
        assert_eq!(state.recording, None);
        assert_eq!(state.error, None);
        assert_eq!(state.bindings[index], "Mod+N");
    }

    #[test]
    fn reset_one_and_reset_all_preserve_the_independent_global_shortcut() {
        let mut state = ShortcutsState::default();
        assert_eq!(state.global_toggle, None);
        state.recording = Some(RecordingTarget::GlobalToggle);
        let f8 = Keystroke::parse("f8").unwrap();
        state.record(&f8);
        assert_eq!(state.error, Some(ShortcutError::MissingModifier));
        state.record(&primary("f8"));
        assert_eq!(state.global_toggle(), Some("Mod+F8"));
        let first = item("newSession");
        let second = item("openProject");
        state.recording = Some(RecordingTarget::Item(first));
        state.record(&primary("f8"));
        assert_eq!(state.error, Some(ShortcutError::Conflict(Conflict::Global)));
        state.record(&f8);
        assert_eq!(state.bindings[first], "F8");
        state.recording = Some(RecordingTarget::Item(second));
        state.record(&primary("n"));
        assert_eq!(state.customized_count(false), 2);
        state.reset_one(RecordingTarget::Item(first));
        assert_eq!(state.bindings[first], "Mod+N");
        assert_eq!(state.customized_count(false), 1);
        assert_eq!(
            state.find_conflict(RecordingTarget::Item(first), &state.bindings[first]),
            Some(Conflict::Custom(second))
        );
        state.reset_all(false);
        assert_eq!(state.customized_count(false), 0);
        assert_eq!(state.bindings[second], "Mod+O");
        assert_eq!(state.global_toggle(), Some("Mod+F8"));
        state.reset_one(RecordingTarget::GlobalToggle);
        assert_eq!(state.global_toggle, None);
    }

    #[cfg(windows)]
    #[test]
    fn windows_recordings_keep_shift_for_folded_punctuation_and_digits() {
        let mut stroke = Keystroke::parse("ctrl-a").unwrap();
        for (symbol, base) in [("?", "/"), ("!", "1"), ("|", "\\"), ("+", "=")] {
            stroke.key = symbol.into();
            stroke.key_char = None;
            for target in [RecordingTarget::Item(0), RecordingTarget::GlobalToggle] {
                let recorded = recorded_combo(&stroke, target).unwrap().unwrap();
                assert_eq!(recorded, format!("Mod+Shift+{base}"));
                assert!(matches_binding(&stroke, &recorded));
                assert!(hotkeys::key(&recorded).is_some());
            }
        }
    }

    #[test]
    fn recorder_and_reset_tooltips_use_platform_caps_without_changing_bindings() {
        let binding = "Mod+Ctrl+Alt+Shift+Left";
        assert_eq!(platform_caps(binding, false), ["Ctrl", "Alt", "Shift", "←"]);
        assert_eq!(platform_caps(binding, true), ["⌃", "⌥", "⇧", "⌘", "←"]);
        assert_eq!(platform_caps("Mod+Enter", true), ["⌘", "↩"]);
        assert_eq!(platform_caps("Mod+Enter", false), ["Ctrl", "Enter"]);
        assert_eq!(platform_caps("Shift+Tab", true), ["⇧", "⇥"]);
        assert_eq!(platform_caps("Ctrl+Delete", true), ["⌃", "⌦"]);
        assert_eq!(platform_caps("Alt+Backspace", true), ["⌥", "⌫"]);
        assert_eq!(platform_caps("Mod++", false), ["Ctrl", "+"]);
    }

    #[test]
    fn control_and_mod_aliases_follow_the_dispatcher_on_this_platform() {
        let state = ShortcutsState::default();
        let alias = "Mod+`";
        assert_eq!(
            combos_equivalent(alias, "Ctrl+`"),
            !cfg!(target_os = "macos")
        );
        assert_eq!(
            state.find_conflict(RecordingTarget::GlobalToggle, alias),
            (!cfg!(target_os = "macos")).then(|| Conflict::Custom(item("toggleTerminal")))
        );
    }

    #[test]
    fn capture_area_requires_modifier_tracks_conflicts_and_survives_reset_all() {
        let mut state = ShortcutsState::default();
        assert_eq!(state.capture_area(), None);
        assert!(!state.capture_area_global());

        state.recording = Some(RecordingTarget::CaptureArea);
        // Bare function keys are rejected just like globalToggle (validateGlobalShortcut).
        state.record(&Keystroke::parse("f8").unwrap());
        assert_eq!(state.error, Some(ShortcutError::MissingModifier));
        assert_eq!(state.capture_area(), None);

        // Recording a valid modified combo succeeds.
        state.record(&Keystroke {
            key: "4".into(),
            modifiers: gpui::Modifiers {
                platform: cfg!(target_os = "macos"),
                control: !cfg!(target_os = "macos"),
                alt: true,
                ..Default::default()
            },
            ..Default::default()
        });
        assert_eq!(state.capture_area(), Some("Mod+Alt+4"));
        assert_eq!(state.recording, None);
        assert_eq!(state.error, None);

        // Bidirectional conflict detection when macOS captureArea is active.
        assert_eq!(
            state.find_conflict_on(RecordingTarget::GlobalToggle, "Mod+Alt+4", true),
            Some(Conflict::CaptureArea)
        );
        assert_eq!(
            state.find_conflict_on(RecordingTarget::Item(item("newSession")), "Mod+Alt+4", true),
            Some(Conflict::CaptureArea)
        );
        // On non-macOS, a synced captureArea setting does not block other shortcuts.
        assert_eq!(
            state.find_conflict_on(RecordingTarget::GlobalToggle, "Mod+Alt+4", false),
            None
        );

        // reset_all leaves capture_area and capture_area_global intact.
        state.set_capture_area_global(true);
        state.reset_all(false);
        assert_eq!(state.capture_area(), Some("Mod+Alt+4"));
        assert!(state.capture_area_global());

        // reset_one clears capture_area cleanly.
        state.reset_one(RecordingTarget::CaptureArea);
        assert_eq!(state.capture_area(), None);
    }
}
