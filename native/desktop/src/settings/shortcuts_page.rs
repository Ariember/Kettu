use gpui::{Context, Div, FocusHandle, Keystroke, Role, Subscription, Window, div, prelude::*, px};

use crate::{
    Workbench,
    ui::{Theme, col, row},
};

use super::controls::{
    PillTone, card, first_group_head, ghost_btn, group_head, kbd_combo, page_header, setting_row,
    status_pill,
};

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum ShortcutGroup {
    General,
    Sessions,
    Composer,
    Terminal,
}

impl ShortcutGroup {
    const ALL: &[Self] = &[
        Self::General,
        Self::Sessions,
        Self::Composer,
        Self::Terminal,
    ];

    fn title(self, t: Theme) -> &'static str {
        match self {
            Self::General => t.tr("General", "通用"),
            Self::Sessions => t.tr("Sessions", "会话"),
            Self::Composer => t.tr("Composer", "输入框"),
            Self::Terminal => t.tr("Terminal", "终端"),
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

pub(crate) const SHORTCUT_COUNT: usize = 15;

pub(crate) const SHORTCUT_DEFS: [ShortcutDef; SHORTCUT_COUNT] =
    include!(concat!(env!("OUT_DIR"), "/shortcuts.rs"));

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum RecordingTarget {
    GlobalToggle,
    Item(usize),
}

const RESERVED_SHORTCUTS: &[(&str, &str)] =
    include!(concat!(env!("OUT_DIR"), "/reserved_shortcuts.rs"));

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Conflict {
    Custom(usize),
    Builtin(&'static str),
    Global,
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
    pub(crate) bindings: [String; SHORTCUT_COUNT],
    pub(crate) recording: Option<RecordingTarget>,
    error: Option<ShortcutError>,
    recording_blur: Option<Subscription>,
}

impl Default for ShortcutsState {
    fn default() -> Self {
        Self {
            global_toggle: None,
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

    pub(crate) fn binding(&self, id: &str) -> &str {
        let index = SHORTCUT_DEFS
            .iter()
            .position(|d| d.row_id == id)
            .expect("registered shortcut");
        &self.bindings[index]
    }

    pub(crate) fn label(&self, id: &str) -> String {
        combo_to_caps(self.binding(id)).join(if cfg!(target_os = "macos") { "" } else { "+" })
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
            RecordingTarget::GlobalToggle => self.global_toggle = None,
            RecordingTarget::Item(index) => {
                self.bindings[index] = SHORTCUT_DEFS[index].default_combo.to_owned()
            }
        }
    }

    fn find_conflict(&self, target: RecordingTarget, candidate: &str) -> Option<Conflict> {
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
        if target != RecordingTarget::GlobalToggle
            && self
                .global_toggle
                .as_deref()
                .is_some_and(|global| combos_equivalent(global, candidate))
        {
            return Some(Conflict::Global);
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
            RecordingTarget::GlobalToggle => self.global_toggle = Some(combo),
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
    let mac = cfg!(target_os = "macos");
    let mut out = Vec::new();
    for token in split_combo_tokens(combo) {
        let cap = match token {
            "Mod" => {
                if mac {
                    "⌘"
                } else {
                    "Ctrl"
                }
            }
            "Ctrl" => {
                if mac {
                    "⌃"
                } else {
                    "Ctrl"
                }
            }
            "Alt" => {
                if mac {
                    "⌥"
                } else {
                    "Alt"
                }
            }
            "Shift" => {
                if mac {
                    "⇧"
                } else {
                    "Shift"
                }
            }
            "Super" => {
                if mac {
                    "⌘"
                } else {
                    "Win"
                }
            }
            other => other,
        };
        if !out.iter().any(|existing: &String| existing == cap) || token == cap {
            out.push(cap.to_owned());
        }
    }
    out
}

fn recorded_combo(
    stroke: &Keystroke,
    target: RecordingTarget,
) -> Result<Option<String>, ShortcutError> {
    let lower = stroke.key.to_ascii_lowercase();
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

    let mods = stroke.modifiers;
    let mac = cfg!(target_os = "macos");
    if stroke.is_ime_in_progress() || (!mac && mods.platform) {
        return Err(ShortcutError::Unsupported);
    }
    let key = normalize_key_label(&lower).ok_or(ShortcutError::Unsupported)?;
    let is_function = key.starts_with('F') && key.len() > 1;
    if !mods.platform
        && !mods.control
        && !mods.alt
        && (!is_function || target == RecordingTarget::GlobalToggle)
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
    let state = &this.settings.shortcuts;
    let handles = window.use_state(cx, |_, cx| {
        std::array::from_fn::<_, { SHORTCUT_COUNT + 1 }, _>(|_| cx.focus_handle().tab_stop(true))
    });
    let handles = handles.read(cx).clone();
    let mut flashed = this.settings.row_state();
    if flashed.reveal_scroll.is_some() && flashed.flashed.is_none() {
        flashed.focused = handles
            .iter()
            .position(|handle| handle.is_focused(window))
            .map(|index| {
                if index == SHORTCUT_COUNT {
                    "shortcut-global-toggle"
                } else {
                    SHORTCUT_DEFS[index].row_id
                }
            });
    }
    let live = this.live.is_some();
    let count = state.customized_count(live);
    let reset_label = t.tr("Reset all", "全部恢复默认");
    let reset = if count == 0 {
        row()
            .h(px(30.))
            .px(px(11.))
            .rounded(px(7.))
            .border_1()
            .border_color(t.c("border-default"))
            .text_size(px(t.ui - 0.5))
            .text_color(t.c("shell-muted"))
            .opacity(0.5)
            .child(reset_label)
            .into_any_element()
    } else {
        super::controls::secondary_btn(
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
        .into_any_element()
    };
    let guide = match count {
        0 => t
            .tr(
                "Click any shortcut to record a new key combination. Press Esc to cancel.",
                "点击右侧键位即可录制新快捷键，按 Esc 取消。",
            )
            .to_owned(),
        n if t.zh => format!("已自定义 {n} 项快捷键。点击右侧键位即可录制新快捷键。"),
        n => format!(
            "{n} customized shortcut{}. Click any shortcut to record a new key combination.",
            if n == 1 { "" } else { "s" }
        ),
    };

    let mut root = col().child(page_header(
        t,
        t.tr("Shortcuts", "快捷键"),
        t.tr(
            "Customize keyboard shortcuts for frequent actions.",
            "自定义高频核心操作的快捷键。",
        ),
    ));
    if !live {
        let (global, warning) = recorder(
            t,
            state,
            RecordingTarget::GlobalToggle,
            &handles[SHORTCUT_COUNT],
            cx,
        );
        root = root
        .child(first_group_head(
            t,
            t.tr("Global", "全局"),
            None,
            None,
            Some(t.tr(
                "Off by default. This preview keeps the shortcut in memory without registering it with the system.",
                "默认关闭。本地预览仅在当前窗口中保存该组合键，不向系统注册全局热键。",
            )),
        ))
        .child(card(t, false).child(setting_row(
            t,
            "shortcut-global-toggle",
            flashed,
            true,
            global_title(t),
            Some(t.tr(
                "Bring Kettu’s main window to the front from any app, or hide it when already focused.",
                "在任意应用中将 Kettu 主窗口呼出到最前，窗口已聚焦时再次按下可快速隐藏。",
            )),
            global,
        )).children(warning));
    }
    root = root.child(group_head(
        t,
        ShortcutGroup::General.title(t),
        None,
        Some(reset),
        Some(&guide),
    ));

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
            let (control, warning) = recorder(t, state, target, &handles[index], cx);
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
    t.tr("Show or hide Kettu", "呼出或隐藏 Kettu")
}

fn recorder(
    t: Theme,
    state: &ShortcutsState,
    target: RecordingTarget,
    focus: &FocusHandle,
    cx: &mut Context<Workbench>,
) -> (Div, Option<gpui::Stateful<Div>>) {
    let recording = state.recording == Some(target);
    let (id, title, combo, reset) = match target {
        RecordingTarget::GlobalToggle => (
            "rec-global",
            global_title(t),
            state.global_toggle.as_deref(),
            state.global_toggle.as_ref().map(|_| t.tr("Clear", "清除")),
        ),
        RecordingTarget::Item(index) => {
            let def = &SHORTCUT_DEFS[index];
            let combo = state.bindings[index].as_str();
            (
                def.row_id,
                t.tr(def.en_title, def.zh_title),
                Some(combo),
                (!combos_equivalent(combo, def.default_combo)).then_some(t.tr("Reset", "恢复默认")),
            )
        }
    };

    let existing_conflict = combo.and_then(|binding| state.find_conflict(target, binding));
    let warning = if recording { state.error } else { None }
        .or_else(|| existing_conflict.map(ShortcutError::Conflict));
    let aria = if t.zh {
        format!("修改“{title}”的快捷键")
    } else {
        format!("Change shortcut for {title}")
    };
    let handle = focus.clone();
    let button = crate::ui::test_target(row(), id)
        .id((id, 1usize))
        .role(Role::Button)
        .aria_label(aria)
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
            div()
                .px(px(4.))
                .child(t.tr("Press keys… (Esc to cancel)", "按下快捷键…（Esc 取消）"))
        } else if let Some(binding) = combo {
            kbd_combo(t, &combo_to_caps(binding))
        } else {
            div().px(px(4.)).child(t.tr("Not set", "未设置"))
        });

    let control = row()
        .flex_wrap()
        .gap(px(8.))
        .when(!recording && existing_conflict.is_some(), |s| {
            s.child(status_pill(t, PillTone::Warning, t.tr("Conflict", "冲突")))
        })
        .when_some(reset.filter(|_| !recording), |s, label| {
            let focus = focus.clone();
            s.child(ghost_btn(
                t,
                (id, 2usize),
                label,
                cx,
                move |this, window, cx| {
                    this.settings.shortcuts.reset_one(target);
                    focus.focus(window, cx);
                    cx.notify();
                },
            ))
        })
        .child(button);
    let message = warning.map(|error| {
        let text = error.message(t, target);
        div()
            .id((id, 3usize))
            .role(Role::Alert)
            .aria_label(text.clone())
            .px(px(16.))
            .pb(px(11.))
            .text_size(px(t.ui - 1.))
            .line_height(px(17.))
            .text_color(t.c("danger"))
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
                let name = t.tr(def.en_title, def.zh_title);
                if t.zh {
                    format!("与“{name}”冲突，请先修改该项或改用其他按键。")
                } else {
                    format!("Conflicts with “{name}”. Change it first or pick another shortcut.")
                }
            }
            Self::Conflict(Conflict::Builtin(action)) => {
                let name = builtin_title(t, action);
                if t.zh {
                    format!("与内置快捷键“{name}”冲突，请改用其他按键。")
                } else {
                    format!("Conflicts with built-in shortcut “{name}”. Pick another shortcut.")
                }
            }
            Self::Conflict(Conflict::Global) => t
                .tr(
                    "Conflicts with the global “Show or hide Kettu” shortcut.",
                    "与全局“呼出或隐藏 Kettu”快捷键冲突，请改用其他按键。",
                )
                .to_owned(),
            Self::ReservedSystem => t
                .tr(
                    "System shortcuts cannot be overwritten. Choose another combination.",
                    "系统保留快捷键不可覆盖，请改用其他按键组合。",
                )
                .to_owned(),
            Self::Unsupported => if cfg!(target_os = "macos") {
                t.tr(
                    "That key is not supported here. Finish IME input before recording.",
                    "当前不支持该按键，请先结束输入法组合态后再录制。",
                )
            } else {
                t.tr(
                    "That key is not supported here. Avoid the Windows/Super key or IME input.",
                    "当前不支持该按键，请勿使用 Win/Super 键或输入法候选态。",
                )
            }
            .to_owned(),
            Self::MissingModifier => match (target, cfg!(target_os = "macos")) {
                (RecordingTarget::GlobalToggle, true) => t.tr(
                    "Include at least one modifier key (⌘, ⌃ or ⌥) with a key.",
                    "请至少包含一个修饰键（⌘、⌃ 或 ⌥）。",
                ),
                (RecordingTarget::GlobalToggle, false) => t.tr(
                    "Include at least one modifier key (Ctrl or Alt) with a key.",
                    "请至少包含一个修饰键（Ctrl 或 Alt）。",
                ),
                (_, true) => t.tr(
                    "Include ⌘, ⌃ or ⌥ with a key, or use a function key (F1–F12).",
                    "请配合 ⌘、⌃ 或 ⌥ 使用，或直接使用功能键（F1–F12）。",
                ),
                (_, false) => t.tr(
                    "Include Ctrl or Alt with a key, or use a function key (F1–F12).",
                    "请配合 Ctrl 或 Alt 使用，或直接使用功能键（F1–F12）。",
                ),
            }
            .to_owned(),
        }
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
}
