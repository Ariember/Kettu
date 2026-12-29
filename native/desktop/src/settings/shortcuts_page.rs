use gpui::{
    Context, Div, Entity, FocusHandle, Focusable, FontWeight, Keystroke, Role, Subscription,
    Window, div, prelude::*, px,
};

use gpui_component::{
    input::{Input, InputEvent, InputState},
    tooltip::Tooltip,
};

use crate::{
    Workbench,
    settings_live::hotkeys::{self, Status},
    ui::{Theme, col, icon, row},
};

use super::controls::{
    PillTone, RowState, card, first_group_head, ghost_btn_small, group_head, inline_select_menu,
    kbd_combo, page_header, select_trigger, setting_row, status_pill, switch_btn,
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
    const COLUMNS: [&[Self]; 2] = [
        &[Self::General, Self::Terminal],
        &[Self::Sessions, Self::Composer, Self::Git],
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
    StopSession,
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
    StopSession,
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
    stop_session: String,
    stop: Option<global_hotkey::hotkey::HotKey>,
    pub(crate) bindings: [String; SHORTCUT_COUNT],
    pub(crate) recording: Option<RecordingTarget>,
    error: Option<ShortcutError>,
    blocked_reset: Option<usize>,
    recording_blur: Option<Subscription>,
    filter: Option<ShortcutFilter>,
}

struct ShortcutFilter {
    input: Entity<InputState>,
    _subscription: Subscription,
    epoch: usize,
    zh: bool,
}

impl Default for ShortcutsState {
    fn default() -> Self {
        Self {
            global_toggle: None,
            capture_area: None,
            capture_area_global: false,
            stop_session: "esc".into(),
            stop: None,
            bindings: SHORTCUT_DEFS.map(|def| def.default_combo.to_owned()),
            recording: None,
            error: None,
            blocked_reset: None,
            recording_blur: None,
            filter: None,
        }
    }
}

impl ShortcutsState {
    pub(super) fn filter_input(&self) -> Option<&Entity<InputState>> {
        self.filter.as_ref().map(|f| &f.input)
    }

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

    pub(crate) fn stop_session(&self) -> &str {
        &self.stop_session
    }

    pub(crate) fn set_stop_session(&mut self, value: &str) {
        self.stop_session = match value {
            "esc" | "double-esc" | "off" => value.to_owned(),
            _ => normalize_custom_binding(value).unwrap_or_else(|| "esc".into()),
        };
    }

    pub(crate) fn stop_session_keys(&self) -> Option<&str> {
        match self.stop_session() {
            "esc" => Some("Esc"),
            "double-esc" => Some("Esc Esc"),
            "off" => None,
            binding => Some(binding),
        }
    }

    fn custom_stop_session(&self) -> Option<&str> {
        match self.stop_session() {
            "esc" | "double-esc" | "off" => None,
            binding => Some(binding),
        }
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
        self.blocked_reset = None;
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
            RecordingTarget::StopSession => self.set_stop_session("esc"),
            RecordingTarget::Item(index) => {
                let default = SHORTCUT_DEFS[index].default_combo;
                if self.find_conflict(target, default).is_some() {
                    self.blocked_reset = Some(index);
                } else {
                    self.bindings[index] = default.to_owned();
                }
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
        if let Some(&(action, _)) =
            reserved_shortcuts().find(|(_, keys)| combos_equivalent(keys, candidate))
        {
            return Some(Conflict::Builtin(action));
        }
        if self
            .stop
            .is_some_and(|stop| hotkeys::key(candidate) == Some(stop))
        {
            return Some(Conflict::Stop);
        }
        if target != RecordingTarget::StopSession
            && self
                .custom_stop_session()
                .is_some_and(|stop| combos_equivalent(stop, candidate))
        {
            return Some(Conflict::StopSession);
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
            RecordingTarget::StopSession => self.stop_session = combo,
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

fn reserved_shortcuts() -> impl Iterator<Item = &'static (&'static str, &'static str)> {
    // Older generated tables included Ctrl+T. Only the focused browser pane owns it.
    RESERVED_SHORTCUTS
        .iter()
        .filter(|(id, _)| *id != "newBrowserTab")
}

fn normalize_custom_binding(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() || value.len() > 64 {
        return None;
    }
    let mut tokens = value.split('+');
    let raw_key = tokens.next_back()?;
    let key = normalize_key_label(&raw_key.to_ascii_lowercase())?;
    if (raw_key.len() == 1 || key.len() == 1) && !raw_key.eq_ignore_ascii_case(&key) {
        return None;
    }
    let mut modifiers = [false; 4];
    for token in tokens {
        let slot = match token.trim().to_ascii_lowercase().as_str() {
            "mod" | "cmd" | "command" | "cmdorctrl" => 0,
            "ctrl" | "control" => 1,
            "alt" | "option" | "opt" => 2,
            "shift" => 3,
            _ => return None,
        };
        if std::mem::replace(&mut modifiers[slot], true) {
            return None;
        }
    }
    let [primary, control, alt, shift] = modifiers;
    let function = key.starts_with('F') && key.len() > 1;
    if !(primary || control || alt || function)
        || (!control && is_reserved_system_combo(primary, alt, shift, &key))
    {
        return None;
    }
    let mut result = String::new();
    for (pressed, prefix) in modifiers
        .into_iter()
        .zip(["Mod+", "Ctrl+", "Alt+", "Shift+"])
    {
        if pressed {
            result.push_str(prefix);
        }
    }
    result.push_str(&key);
    Some(result)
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
            .strip_prefix("Mod+Ctrl+")
            .or_else(|| binding.strip_prefix("Mod+"))
            .or_else(|| binding.strip_prefix("Ctrl+"))
    }
    a == b
        || (!cfg!(target_os = "macos")
            && control_suffix(a)
                .zip(control_suffix(b))
                .is_some_and(|(a, b)| a == b))
}

pub(crate) fn combo_to_caps(combo: &str) -> Vec<String> {
    if combo == "Esc Esc" {
        return vec!["Esc".into(), "Esc".into()];
    }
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
    let (filter, query) = shortcut_filter(this, window, cx);
    this.settings.shortcuts.stop = hotkeys::key(this.configured_stop_shortcut());
    let state = &this.settings.shortcuts;
    let handles = window.use_state(cx, |_, cx| {
        std::array::from_fn::<_, { SHORTCUT_COUNT + 3 }, _>(|_| cx.focus_handle().tab_stop(true))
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
                } else if index == SHORTCUT_COUNT + 2 {
                    "shortcut-stopSession"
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
                this.sync_live_settings(cx);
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
    root = root
        .child(group_head(
            t,
            t.setting("shortcuts.groups.sessions"),
            None,
            None,
            None,
        ))
        .child(stop_session_card(
            this,
            flashed,
            &handles[SHORTCUT_COUNT + 2],
            cx,
        ));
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
                group_head(
                    t,
                    t.setting("shortcuts.groups.inApp"),
                    None,
                    None,
                    Some(&guide),
                )
                .mt(px(0.))
                .min_w_0()
                .max_w_full(),
            )
            .child(
                row()
                    .gap(px(8.))
                    .flex_wrap()
                    .max_w_full()
                    .child(filter)
                    .child(
                        crate::ui::test_target(div(), "shortcut-all")
                            .flex_shrink_0()
                            .child(reset),
                    ),
            ),
    );

    root.child(shortcut_sheet(this, &handles, flashed, &query, cx))
}

fn shortcut_filter(
    this: &mut Workbench,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> (Div, String) {
    let t = this.theme;
    let epoch = this.settings.scroll_epoch;
    let label = t.setting("shortcuts.filterPlaceholder");
    let filter = &mut this.settings.shortcuts.filter;
    if filter
        .as_ref()
        .is_none_or(|f| f.epoch != epoch || f.zh != t.zh)
    {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(label));
        let subscription = cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        *filter = Some(ShortcutFilter {
            input,
            _subscription: subscription,
            epoch,
            zh: t.zh,
        });
    }
    let input = &filter.as_ref().unwrap().input;
    let query = input.read(cx).value().trim().to_lowercase();
    let focused = input.read(cx).focus_handle(cx).is_focused(window);
    let control = row()
        .w(px(176. * t.ui_scale()))
        .max_w_full()
        .h(px(28. * t.ui_scale()))
        .px(px(8.))
        .gap(px(6.))
        .rounded(px(8.))
        .bg(t.c("bg-subtle"))
        .border_1()
        .border_color(t.c(if focused {
            "control-on"
        } else {
            "border-default"
        }))
        .child(icon("Search01Icon", 13., t.c("shell-muted")))
        .child(
            div()
                .id("shortcut-filter")
                .aria_label(label)
                .flex_1()
                .min_w_0()
                .child(
                    Input::new(input)
                        .appearance(false)
                        .bordered(false)
                        .focus_bordered(false)
                        .cleanable(true)
                        .text_size(px(t.ui - 1.))
                        .px_0()
                        .py_0()
                        .w_full(),
                ),
        );
    (control, query)
}

fn stop_session_card(
    this: &Workbench,
    flashed: RowState<'_>,
    handle: &FocusHandle,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let state = &this.settings.shortcuts;
    let target = RecordingTarget::StopSession;
    let custom = state.recording == Some(target) || state.custom_stop_session().is_some();
    let mode = if custom {
        "custom"
    } else {
        state.stop_session()
    };
    let modes = [
        (
            "esc",
            t.setting("shortcuts.stopSession.modes.esc"),
            Some(t.setting("shortcuts.stopSession.modes.escHint")),
        ),
        (
            "double-esc",
            t.setting("shortcuts.stopSession.modes.doubleEsc"),
            Some(t.setting("shortcuts.stopSession.modes.doubleEscHint")),
        ),
        (
            "custom",
            t.setting("shortcuts.stopSession.modes.custom"),
            Some(t.setting("shortcuts.stopSession.modes.customHint")),
        ),
        (
            "off",
            t.setting("shortcuts.stopSession.modes.off"),
            Some(t.setting("shortcuts.stopSession.modes.offHint")),
        ),
    ];
    let menu = "menu-shortcut-stop-session";
    let (record, warning) = recorder(t, state, target, handle, Status::Off, cx);
    let &(mode, mode_label, _) = modes
        .iter()
        .find(|(value, _, _)| *value == mode)
        .expect("normalized stop session mode");
    let controls = row()
        .max_w_full()
        .flex_wrap()
        .justify_end()
        .gap(px(8.))
        .when(custom, |el| el.child(record))
        .child(select_trigger(
            t,
            menu,
            this.settings.open_menu,
            None,
            mode_label,
            cx,
        ));
    card(t, false)
        .child(setting_row(
            t,
            "shortcut-stopSession",
            flashed,
            true,
            t.setting("shortcuts.items.stopSession.name"),
            Some(t.setting("shortcuts.items.stopSession.description")),
            controls,
        ))
        .children(warning)
        .when(this.settings.open_menu == Some(menu), |card| {
            let focus = handle.clone();
            card.child(inline_select_menu(
                t,
                "menu-shortcut-stop-session-opt",
                mode,
                &modes,
                cx,
                move |this, choice, window, cx| {
                    let state = &mut this.settings.shortcuts;
                    state.cancel_recording();
                    if choice == "custom" {
                        state.toggle_recording(target, &focus, window, cx);
                    } else if choice != state.stop_session() {
                        state.set_stop_session(choice);
                        this.sync_live_settings(cx);
                    }
                    cx.notify();
                },
            ))
        })
}

fn fixed_shortcuts(group: ShortcutGroup, settings: &super::Settings) -> Vec<(&'static str, &str)> {
    let mac = cfg!(target_os = "macos");
    match group {
        ShortcutGroup::General => vec![
            ("back", if mac { "Mod+[" } else { "Alt+Left" }),
            ("forward", if mac { "Mod+]" } else { "Alt+Right" }),
            ("history", if mac { "Mod+Y" } else { "Mod+H" }),
            ("zoomIn", "Mod+="),
            ("zoomOut", "Mod+-"),
            ("resetZoom", "Mod+0"),
            ("wheelZoom", "Mod+Wheel"),
            ("filesSearch", "Mod+P"),
            ("newBrowserTab", "Mod+T"),
            ("devTools", if mac { "Mod+Alt+I" } else { "Mod+Shift+I" }),
            ("close", "Mod+W"),
            ("quit", "Mod+Q"),
        ],
        ShortcutGroup::Sessions => {
            let mut entries = vec![("focusPane", "Mod+1-9"), ("answerPermission", "1-9")];
            if let Some(keys) = settings.shortcuts.stop_session_keys() {
                entries.push(("cancelTurn", keys));
            }
            entries.push(("findInSession", "Mod+F"));
            entries
        }
        ShortcutGroup::Composer => {
            let (send, alternate, newline) = if settings.send_with_enter {
                ("Enter", "Mod+Enter", "Shift+Enter")
            } else {
                ("Mod+Enter", "Mod+Shift+Enter", "Enter")
            };
            vec![
                ("send", send),
                (
                    if settings.queue_while_running {
                        "sendNow"
                    } else {
                        "queue"
                    },
                    alternate,
                ),
                ("newLine", newline),
                ("addFiles", "Mod+U"),
                ("addMenu", "Mod+Shift+A"),
                ("stashPrompt", "Alt+Shift+S"),
            ]
        }
        ShortcutGroup::Terminal => vec![("newTerminal", "Ctrl+Shift+`"), ("askSelection", "Mod+L")],
        ShortcutGroup::Git => Vec::new(),
    }
}

fn sheet_caps(t: Theme, keys: &str) -> Vec<String> {
    combo_to_caps(keys)
        .into_iter()
        .map(|key| match key.as_str() {
            "Enter" => "↵".to_owned(),
            "1-9" => "1–9".to_owned(),
            "Wheel" => builtin_title(t, "wheel").to_owned(),
            _ => key,
        })
        .collect()
}

fn fixed_display(t: Theme, keys: &str) -> String {
    if keys == "Esc Esc" {
        return keys.to_owned();
    }
    sheet_caps(t, keys).join(if cfg!(target_os = "macos") { "" } else { "+" })
}

fn shortcut_matches(t: Theme, query: &str, keys: &str, name: &str, description: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let caps = sheet_caps(t, keys);
    let shown = caps.join(if cfg!(target_os = "macos") { "" } else { "+" });
    [name, description, &shown, &caps.join(" "), keys]
        .join(" ")
        .to_lowercase()
        .contains(query)
}

fn shortcut_sheet(
    this: &Workbench,
    handles: &[FocusHandle],
    flashed: RowState<'_>,
    query: &str,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let state = &this.settings.shortcuts;
    let mono = this.settings.code_family();
    let live = this.live.is_some();
    let mut columns = Vec::new();
    for groups in ShortcutGroup::COLUMNS {
        let mut column = col().min_w_0().gap(px(16.));
        let mut populated = false;
        for &group in groups {
            let mut rows = col().min_w_0();
            let mut first = true;
            let line = || {
                row()
                    .min_w_0()
                    .gap(px(8.))
                    .justify_between()
                    .min_h(px(34. * t.ui_scale()))
                    .py(px(3.))
                    .text_size(px(t.ui))
                    .line_height(px(20. * t.ui_scale()))
            };
            for (index, def) in SHORTCUT_DEFS.iter().enumerate() {
                if def.group != group || (live && !super::live_shortcut(def.row_id)) {
                    continue;
                }
                let title = t.tr(def.en_title, def.zh_title);
                let desc = t.tr(def.en_desc, def.zh_desc);
                let keys = &state.bindings[index];
                if !shortcut_matches(t, query, keys, title, desc) {
                    continue;
                }
                let customized = !combos_equivalent(keys, def.default_combo);
                let target = RecordingTarget::Item(index);
                let (control, warning) =
                    recorder(t, state, target, &handles[index], Status::Off, cx);
                let label = row()
                    .id((def.row_id, 5usize))
                    .min_w_0()
                    .flex_1()
                    .gap(px(6.))
                    .aria_description(desc)
                    .tooltip(move |window, cx| {
                        Tooltip::new(format!("{title} · {desc}")).build(window, cx)
                    })
                    .when(customized, |el| {
                        el.child(
                            div()
                                .size(px(6.))
                                .rounded_full()
                                .flex_none()
                                .bg(t.c("control-on")),
                        )
                    })
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(t.c("shell-ink"))
                            .child(title),
                    );
                let item = line().child(label).child(
                    control
                        .flex_shrink_0()
                        .max_w_full()
                        .when(state.recording != Some(target), |el| el.font_family(mono)),
                );
                rows = rows.child(
                    flashed
                        .apply(col().id(def.row_id).min_w_0(), def.row_id, t, first, title)
                        .child(item)
                        .children(warning),
                );
                first = false;
            }
            for (action, keys) in fixed_shortcuts(group, &this.settings) {
                let title = builtin_title(t, action);
                if !shortcut_matches(t, query, keys, title, "") {
                    continue;
                }
                let hint = match action {
                    "newBrowserTab" => t.setting("shortcuts.browserPaneOnlyHint"),
                    "cancelTurn" => t.setting("shortcuts.stopSessionHint"),
                    _ => t.setting("shortcuts.fixedHint"),
                };
                let fixed = line()
                    .id(action)
                    .text_color(t.c("text-secondary"))
                    .aria_description(hint)
                    .tooltip(move |window, cx| {
                        Tooltip::new(format!("{title} · {hint}")).build(window, cx)
                    })
                    .child(div().min_w_0().flex_1().truncate().child(title))
                    .child(
                        div()
                            .flex_none()
                            .px(px(4.))
                            .font_family(mono)
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-muted"))
                            .child(fixed_display(t, keys)),
                    );
                rows = rows.child(flashed.apply(fixed, action, t, first, title));
                first = false;
            }
            if first {
                continue;
            }
            populated = true;
            let heading = div()
                .mb(px(4.))
                .text_size(px(11.5 * t.ui_scale()))
                .line_height(px(16. * t.ui_scale()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("shell-muted"))
                .child(group.title(t));
            column = column.child(col().min_w_0().child(heading).child(rows).when(
                group == ShortcutGroup::Composer,
                |el| {
                    let link = t.setting("shortcuts.sendKeyLink");
                    el.child(
                        row()
                            .mt(px(8.))
                            .gap(px(4.))
                            .flex_wrap()
                            .text_size(px(11.5 * t.ui_scale()))
                            .text_color(t.c("shell-muted"))
                            .child(t.setting("shortcuts.sendKeyNote"))
                            .child(
                                div()
                                    .id("shortcut-send-key-link")
                                    .role(Role::Button)
                                    .aria_label(link)
                                    .focusable()
                                    .tab_stop(true)
                                    .cursor_pointer()
                                    .text_color(t.c("control-on"))
                                    .hover(|s| s.underline())
                                    .focus_visible(|s| s.underline())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.settings.open_section(super::SectionId::Conversation);
                                        this.flash_setting("conv-send-key", cx);
                                    }))
                                    .child(link),
                            ),
                    )
                },
            ));
        }
        if populated {
            columns.push(column);
        }
    }
    let sheet = card(t, false).pt(px(14.)).px(px(16.)).pb(px(16.));
    if columns.is_empty() {
        return sheet.child(
            div()
                .py(px(12.))
                .text_center()
                .text_color(t.c("shell-muted"))
                .child(t.setting("shortcuts.noMatch")),
        );
    }
    if this.settings.body_width <= 528. * t.ui_scale() {
        sheet.gap(px(16.)).children(columns)
    } else {
        sheet.child(
            row()
                .items_start()
                .gap(px(26.))
                .children(columns.into_iter().map(|column| column.flex_1())),
        )
    }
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
    let compact = matches!(target, RecordingTarget::Item(_));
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
        RecordingTarget::StopSession => (
            "rec-stop-session",
            t.setting("shortcuts.items.stopSession.name"),
            state.custom_stop_session(),
            None,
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
    let blocked = state
        .blocked_reset
        .filter(|&index| target == RecordingTarget::Item(index))
        .and_then(|index| state.find_conflict(target, SHORTCUT_DEFS[index].default_combo));
    let warning = if recording { state.error } else { None }
        .or_else(|| blocked.map(ShortcutError::Conflict))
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
        .h(px(if compact { 24. } else { 28. } * t.ui_scale()))
        .px(px(6.))
        .rounded(px(6.))
        .border_1()
        .border_color(gpui::transparent_black())
        .text_size(px(t.ui - 1.))
        .text_color(t.c("shell-muted"))
        .when(compact, |s| {
            s.bg(t.c("bg-surface"))
                .border_color(t.c("border-strong"))
                .text_color(t.c("shell-ink"))
        })
        .hover(|s| s.bg(t.c("shell-hover")))
        .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
        .when(recording, |s| {
            s.bg(t.c("control-on-tint"))
                .border_color(t.c("control-on"))
                .text_color(t.c("shell-ink"))
        })
        .when(warning.is_some(), |s| s.border_color(t.c("danger")))
        .capture_key_down(
            cx.listener(move |this, event: &gpui::KeyDownEvent, window, cx| {
                if this.settings.shortcuts.recording != Some(target) {
                    return;
                }
                cx.stop_propagation();
                window.prevent_default();
                if !event.is_held {
                    this.settings.shortcuts.record(&event.keystroke);
                    if this.settings.shortcuts.recording.is_none() {
                        this.sync_live_settings(cx);
                    }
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
            if compact {
                div().child(formatted_combo(binding))
            } else {
                kbd_combo(t, &combo_to_caps(binding))
            }
        } else {
            div().px(px(4.)).child(t.setting("shortcuts.global.notSet"))
        });

    let control = row()
        .flex_wrap()
        .gap(px(if compact { 4. } else { 8. }))
        .when(!compact && !recording && existing_conflict.is_some(), |s| {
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
                RecordingTarget::StopSession => unreachable!("uses the mode selector"),
                RecordingTarget::Item(index) => t.setting("shortcuts.resetOneTitle").replace(
                    "{{shortcut}}",
                    &formatted_combo(SHORTCUT_DEFS[index].default_combo),
                ),
            };
            let on_reset =
                move |this: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>| {
                    this.settings.shortcuts.reset_one(target);
                    this.sync_live_settings(cx);
                    focus.focus(window, cx);
                    cx.notify();
                };
            let reset = if compact {
                row()
                    .id((id, 2usize))
                    .role(Role::Button)
                    .aria_label(hint.clone())
                    .focusable()
                    .tab_stop(true)
                    .size(px(24. * t.ui_scale()))
                    .justify_center()
                    .rounded(px(5.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("shell-hover")))
                    .focus_visible(|s| s.border_1().border_color(t.c("focus-ring-color")))
                    .child(icon("ArrowTurnBackwardIcon", 13., t.c("shell-muted")))
                    .on_click(cx.listener(move |this, _, window, cx| on_reset(this, window, cx)))
            } else {
                ghost_btn_small(t, (id, 2usize), label, cx, on_reset)
            }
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
                .px(px(if compact { 0. } else { 16. }))
                .pb(px(if compact { 6. } else { 11. }))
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
        "filesSearch" => t.setting("shortcuts.builtin.filesSearch"),
        "devTools" => t.setting("shortcuts.builtin.devTools"),
        "newBrowserTab" => t.setting("shortcuts.builtin.newBrowserTab"),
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
            Self::Conflict(Conflict::StopSession) => {
                t.setting("shortcuts.errors.conflictStopSession")
            }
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
        } else if state.custom_stop_session().is_some_and(same) {
            Conflict::StopSession
        } else if let Some(i) = state.bindings.iter().position(|s| same(s)) {
            Conflict::Custom(i)
        } else if let Some((action, _)) = reserved_shortcuts().find(|(_, combo)| same(combo)) {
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
    fn filter_matches_translated_text_key_names_and_displayed_caps() {
        let t = Theme {
            dark: false,
            zh: true,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let keys = "Mod+Shift+Enter";
        let matches = |query| shortcut_matches(t, query, keys, "快速回复", "运行中排队");
        assert!(matches("回复"));
        assert!(matches("排队"));
        assert!(matches("mod+shift+enter"));
        if !cfg!(target_os = "macos") {
            assert!(matches("ctrl+shift+↵"));
            assert!(matches("ctrl shift ↵"));
        }
        assert!(!matches("ctrl+z"));
        assert!(shortcut_matches(t, "esc esc", "Esc Esc", "", ""));
        assert_eq!(fixed_display(t, "Esc Esc"), "Esc Esc");
        let settings = super::super::Settings::default();
        for group in ShortcutGroup::COLUMNS.into_iter().flatten() {
            for (action, keys) in fixed_shortcuts(*group, &settings) {
                assert!(!builtin_title(t, action).is_empty());
                assert!(!fixed_display(t, keys).is_empty());
            }
        }
    }

    #[test]
    fn browser_tab_binding_can_also_be_recorded_outside_the_pane() {
        let index = item("newSession");
        let mut state = ShortcutsState {
            recording: Some(RecordingTarget::Item(index)),
            ..Default::default()
        };
        state.record(&primary("t"));
        assert_eq!(state.error, None);
        assert_eq!(state.bindings[index], "Mod+T");
        assert_eq!(
            state.find_conflict(RecordingTarget::StopSession, "Mod+T"),
            Some(Conflict::Custom(index))
        );
    }

    #[test]
    fn stop_session_presets_and_custom_bindings_drive_the_reference_sheet() {
        let mut settings = super::super::Settings::default();
        for (raw, saved, label) in [
            ("esc", "esc", Some("Esc")),
            ("double-esc", "double-esc", Some("Esc Esc")),
            ("off", "off", None),
            ("shift+option+f8", "Alt+Shift+F8", Some("Alt+Shift+F8")),
            ("F12", "F12", Some("F12")),
            ("Mod+C", "esc", Some("Esc")),
            ("Alt+?", "esc", Some("Esc")),
            ("Alt+Alt+R", "esc", Some("Esc")),
            ("R", "esc", Some("Esc")),
            ("", "esc", Some("Esc")),
        ] {
            settings.shortcuts.set_stop_session(raw);
            assert_eq!(settings.shortcuts.stop_session(), saved);
            assert_eq!(
                fixed_shortcuts(ShortcutGroup::Sessions, &settings)
                    .into_iter()
                    .find(|(action, _)| *action == "cancelTurn")
                    .map(|(_, keys)| keys),
                label,
            );
        }
        settings.send_with_enter = false;
        for (mode, action) in [
            ("queue", "sendNow"),
            ("steer", "queue"),
            ("quickReply", "queue"),
        ] {
            settings.set_running_send(mode);
            let rows = fixed_shortcuts(ShortcutGroup::Composer, &settings);
            assert_eq!(rows[0], ("send", "Mod+Enter"));
            assert_eq!(rows[1], (action, "Mod+Shift+Enter"));
            assert_eq!(rows[2], ("newLine", "Enter"));
        }
    }

    #[test]
    fn stop_session_recording_checks_both_directions_and_preserves_cancelled_edits() {
        let mut state = ShortcutsState::default();
        state.set_stop_session("double-esc");
        state.set_global_toggle("Mod+F8");
        state.set_capture_area("Alt+F7");
        let target = RecordingTarget::StopSession;
        assert_eq!(
            state.find_conflict_on(target, "Alt+F7", true),
            Some(Conflict::CaptureArea)
        );
        state.recording = Some(target);
        for (key, conflict) in [
            ("n", Conflict::Custom(item("newSession"))),
            ("f8", Conflict::Global),
            ("p", Conflict::Builtin("filesSearch")),
        ] {
            state.record(&primary(key));
            assert_eq!(state.error, Some(ShortcutError::Conflict(conflict)));
            assert_eq!(state.recording, Some(target));
            assert_eq!(state.stop_session(), "double-esc");
        }
        state.record(&Keystroke::parse("escape").unwrap());
        assert_eq!(state.recording, None);
        assert_eq!(state.stop_session(), "double-esc");
        state.recording = Some(target);
        state.record(&primary("f9"));
        assert_eq!(state.stop_session(), "Mod+F9");
        assert_eq!(state.find_conflict(target, "Mod+F9"), None);
        for other in [
            RecordingTarget::Item(item("newSession")),
            RecordingTarget::CaptureArea,
            RecordingTarget::GlobalToggle,
        ] {
            assert_eq!(
                state.find_conflict(other, "Mod+F9"),
                Some(Conflict::StopSession)
            );
        }
        state.reset_all(false);
        assert_eq!(state.stop_session(), "Mod+F9");
        assert_eq!(state.customized_count(false), 0);
    }

    #[test]
    fn all_reserved_shortcuts_have_localized_conflict_messages() {
        let state = ShortcutsState::default();
        for &(action, keys) in reserved_shortcuts() {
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
            RecordingTarget::StopSession,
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
        assert_eq!(state.bindings[first], "F8");
        assert_eq!(state.customized_count(false), 2);
        assert_eq!(state.blocked_reset, Some(first));
        assert_eq!(
            state.find_conflict(RecordingTarget::Item(first), "Mod+N"),
            Some(Conflict::Custom(second))
        );
        state.reset_one(RecordingTarget::Item(second));
        assert_eq!(state.blocked_reset, None);
        assert_eq!(state.customized_count(false), 1);
        state.reset_all(false);
        assert_eq!(state.customized_count(false), 0);
        assert_eq!(state.bindings[first], "Mod+N");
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
