//! Native GPUI theme manifest projection, resource paging, icon/mix
//! resolution, and standalone JSON export.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde_json::{Map, Value, json};

use super::super::is_theme_id;
use super::colors::{
    BUILTIN_TOKENS, INLINE_CODE_PRESETS, MIN_CONTRAST_AA, PREVIEW_TOKENS, Rgba, SYNTAX_KEYS,
    ThemeMode, builtin_token_value, code_choices_json, color_to_picker_hex, default_code_block_bg,
    find_code_preset, inline_code_contrast_ratio, is_code_preset, is_theme_background_token,
    is_theme_token, lift_color_contrast, packed_rgba, parse_color, parse_gradient_fallback,
    same_parsed_color, sanitize_package_code_theme, theme_colors, theme_contrast, theme_fallbacks,
};
use super::store::{
    AssetKind, BUILTIN_THEME_ID, InstalledTheme, LoadedThemeStore, NOTIFICATION_SOUND_SCENARIOS,
    THEME_FORMAT, THEME_PACKAGE_MAX_FILES, Theme, ThemeBackgroundRegion, ThemeIcons, ThemeOption,
    ThemeTweak, ValueToken, classify_theme_asset, read_package_asset_bytes, theme_slug,
};

const PAGE_BYTES: usize = 6 * 1024 * 1024;
const PAGE_FILES: usize = 32;
const MAX_REFERENCES: usize = THEME_PACKAGE_MAX_FILES * 5;

const IMAGE_AND_SVG: &[AssetKind] = &[AssetKind::Image, AssetKind::Svg];
const FONT_ONLY: &[AssetKind] = &[AssetKind::Font];
const AUDIO_ONLY: &[AssetKind] = &[AssetKind::Audio];
const CODE_ONLY: &[AssetKind] = &[AssetKind::Code];

#[derive(Clone, Debug)]
struct AssetEntry {
    owner: String,
    file: String,
    kind: AssetKind,
}

#[derive(Clone, Debug, Default)]
pub(super) struct ThemeAssets {
    entries: Vec<AssetEntry>,
    ids: HashMap<String, u32>,
    pub unsupported: Vec<String>,
}

impl ThemeAssets {
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(super) fn add_unsupported(&mut self, tag: &str) {
        if !self.unsupported.iter().any(|s| s == tag) {
            self.unsupported.push(tag.to_owned());
        }
    }

    pub(super) fn add(
        &mut self,
        owner: &str,
        file: Option<&str>,
        allowed: &[AssetKind],
    ) -> Result<Option<u32>, &'static str> {
        let Some(file) = file else {
            return Ok(None);
        };
        let (kind, ext) = classify_theme_asset(file).ok_or("invalid_request")?;
        if kind == AssetKind::Video || ext == ".avif" {
            self.add_unsupported(if kind == AssetKind::Video {
                "video"
            } else {
                "avif"
            });
            return Ok(None);
        }
        if !allowed.contains(&kind) {
            self.add_unsupported("asset");
            return Ok(None);
        }
        let key = format!("{owner}\n{file}");
        if let Some(&prev) = self.ids.get(&key) {
            return Ok(Some(prev));
        }
        if self.entries.len() >= MAX_REFERENCES {
            return Err("invalid_request");
        }
        let id = self.entries.len() as u32;
        self.entries.push(AssetEntry {
            owner: owner.to_owned(),
            file: file.to_owned(),
            kind,
        });
        self.ids.insert(key, id);
        Ok(Some(id))
    }

    pub(super) fn page(
        &self,
        profile: &Path,
        store: &LoadedThemeStore,
        offset: usize,
    ) -> Result<Value, &'static str> {
        if offset >= self.entries.len() {
            return Err("invalid_request");
        }
        let mut resources = Vec::new();
        let mut used = 0usize;
        let mut next = offset;
        while next < self.entries.len() && resources.len() < PAGE_FILES {
            let item = &self.entries[next];
            let ceiling = item.kind.max_bytes();
            if used.saturating_add(ceiling) > PAGE_BYTES {
                break;
            }
            let (bytes, mime) =
                read_package_asset_bytes(profile, store, &item.owner, &item.file, &[item.kind])?;
            if bytes.len() > ceiling {
                return Err("conflict");
            }
            used += bytes.len();
            resources.push(json!({
                "id": next as u32,
                "mime": mime,
                "bytes": BASE64.encode(&bytes),
            }));
            next += 1;
        }
        let next_val = if next == self.entries.len() {
            Value::Null
        } else {
            json!(next)
        };
        Ok(json!({
            "offset": offset,
            "next": next_val,
            "resources": resources,
        }))
    }
}

// ---------------------------------------------------------------------------
// Theme mix helpers (`src/shared/theme-mix.ts`)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(super) struct ThemeMixState {
    pub backgrounds: String,
    pub file_icons: String,
    pub sounds: String,
    pub code: String,
    pub app_icon: bool,
    pub tray_icon: bool,
    pub components: Map<String, Value>,
}

impl Default for ThemeMixState {
    fn default() -> Self {
        Self {
            backgrounds: "theme".to_owned(),
            file_icons: "theme".to_owned(),
            sounds: "theme".to_owned(),
            code: "theme".to_owned(),
            app_icon: false,
            tray_icon: false,
            components: Map::new(),
        }
    }
}

impl ThemeMixState {
    pub(super) fn to_json(&self) -> Value {
        json!({
            "backgrounds": self.backgrounds,
            "fileIcons": self.file_icons,
            "sounds": self.sounds,
            "code": self.code,
            "appIcon": self.app_icon,
            "trayIcon": self.tray_icon,
            "components": Value::Object(self.components.clone()),
        })
    }
}

fn normalize_mix_choice(value: Option<&Value>) -> String {
    match value.and_then(Value::as_str) {
        Some("theme") => "theme".to_owned(),
        Some("builtin") | Some(BUILTIN_THEME_ID) => "builtin".to_owned(),
        Some(id) if is_theme_id(id) => id.to_owned(),
        _ => "theme".to_owned(),
    }
}

pub(super) fn read_theme_mix(appearance: Option<&Value>) -> ThemeMixState {
    let Some(app) = appearance.and_then(Value::as_object) else {
        return ThemeMixState::default();
    };
    let raw_mix = app.get("themeMix").and_then(Value::as_object);
    let backgrounds = normalize_mix_choice(
        raw_mix.and_then(|m| m.get("backgrounds").or_else(|| m.get("background"))),
    );
    let file_icons = normalize_mix_choice(raw_mix.and_then(|m| m.get("fileIcons")));
    let sounds = normalize_mix_choice(raw_mix.and_then(|m| m.get("sounds")));
    let code = normalize_mix_choice(raw_mix.and_then(|m| m.get("code")));

    let app_icon = app.get("appIcon").and_then(Value::as_str) == Some("theme")
        || app.get("useThemeAppIcon") == Some(&Value::Bool(true))
        || raw_mix.is_some_and(|m| m.get("appIcon") == Some(&Value::Bool(true)));
    let tray_icon = app.get("trayIconStyle").and_then(Value::as_str) == Some("theme")
        || app.get("useThemeTrayIcon") == Some(&Value::Bool(true))
        || raw_mix.is_some_and(|m| m.get("trayIcon") == Some(&Value::Bool(true)));

    let mut components = Map::new();
    if let Some(picks) = app.get("themeComponents").and_then(Value::as_object) {
        for (k, v) in picks {
            if let Some(id) = v.as_str()
                && is_theme_id(id)
            {
                components.insert(k.clone(), Value::String(id.to_owned()));
            }
        }
    }
    ThemeMixState {
        backgrounds,
        file_icons,
        sounds,
        code,
        app_icon,
        tray_icon,
        components,
    }
}

fn resolve_mix_owner<'a>(
    chosen_id: &'a str,
    choice: &'a str,
    installed: &HashSet<&str>,
) -> (&'a str, bool) {
    if choice == "builtin" || choice == BUILTIN_THEME_ID {
        return (BUILTIN_THEME_ID, false);
    }
    if choice == "theme" {
        if chosen_id == BUILTIN_THEME_ID || installed.contains(chosen_id) {
            return (chosen_id, true);
        }
        return (BUILTIN_THEME_ID, false);
    }
    if installed.contains(choice) {
        return (choice, true);
    }
    if chosen_id == BUILTIN_THEME_ID || installed.contains(chosen_id) {
        return (chosen_id, true);
    }
    (BUILTIN_THEME_ID, false)
}

// ---------------------------------------------------------------------------
// UI & file icon resolution (`src/shared/theme-icons.ts`)
// ---------------------------------------------------------------------------

fn lowercase_icon_map(map: &BTreeMap<String, String>) -> HashMap<String, &str> {
    let mut out = HashMap::new();
    for (k, v) in map {
        let norm = k.trim().to_ascii_lowercase();
        if !norm.is_empty() && !v.is_empty() {
            out.insert(norm, v.as_str());
        }
    }
    out
}

fn ui_icon_aliases(key: &str) -> &'static [&'static str] {
    match key {
        "cancel" => &["close", "x"],
        "tick" => &["check", "checkmark"],
        "plus-sign" => &["plus", "add"],
        "delete" => &["trash", "remove"],
        "pencil-edit" => &["edit", "compose", "new-chat"],
        "note-edit" => &["edit", "compose"],
        "sent" => &["send"],
        "arrow-up" => &["send", "up"],
        "arrow-down" => &["down"],
        "arrow-left" => &["back", "left"],
        "arrow-right" => &["forward", "right"],
        "command-line" => &["terminal", "console"],
        "sidebar-left" => &["sidebar", "sidebar-toggle"],
        "sidebar-right" => &["panel-right"],
        "settings" => &["gear", "preferences"],
        "search" => &["find", "magnifying-glass"],
        "folder" => &["directory"],
        "folder-open" => &["directory-open"],
        "file" => &["document"],
        "copy" => &["clipboard"],
        "sun" => &["light", "light-mode"],
        "moon" => &["dark", "dark-mode"],
        "bubble-chat" => &["chat", "message"],
        "more-horizontal" => &["more", "ellipsis"],
        "more-vertical" => &["more-vertical", "ellipsis-vertical"],
        "help-circle" => &["help"],
        "information-circle" => &["info"],
        "paint-board" => &["theme", "palette"],
        "plug" => &["plugin", "extensions"],
        "globe" => &["browser", "web"],
        "pin" => &["pin"],
        "pin-off" => &["unpin"],
        "refresh" => &["reload"],
        "stop" => &["stop"],
        "play" => &["play", "run"],
        "pause" => &["pause"],
        "attachment" => &["attach", "paperclip"],
        _ => &[],
    }
}

fn camel_to_kebab(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    let mut out = String::with_capacity(value.len() + 4);
    for (i, &ch) in chars.iter().enumerate() {
        if i > 0 {
            let prev = chars[i - 1];
            let boundary = ((prev.is_ascii_lowercase() || prev.is_ascii_digit())
                && ch.is_ascii_uppercase())
                || (prev.is_ascii_alphabetic() && ch.is_ascii_digit())
                || (prev.is_ascii_digit() && ch.is_ascii_alphabetic());
            if boundary {
                out.push('-');
            }
        }
        out.push(ch.to_ascii_lowercase());
    }
    out
}

fn ui_icon_name_candidates(export_name: &str) -> Vec<String> {
    let trimmed = export_name.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut candidates = Vec::new();
    let mut add = |val: &str| {
        let key = val.trim().to_ascii_lowercase();
        if !key.is_empty() && !candidates.contains(&key) {
            candidates.push(key);
        }
    };
    add(trimmed);
    let without_suffix = trimmed.strip_suffix("Icon").unwrap_or(trimmed);
    add(without_suffix);
    let kebab = camel_to_kebab(without_suffix);
    add(&kebab);
    let mut stripped = kebab.as_str();
    loop {
        if let Some(idx) = stripped.rfind('-') {
            let tail = &stripped[idx + 1..];
            if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) {
                stripped = &stripped[..idx];
                continue;
            }
        }
        break;
    }
    let stripped_digits: String = stripped.chars().filter(|c| !c.is_ascii_digit()).collect();
    add(&stripped_digits);

    let aliases = {
        let a = ui_icon_aliases(&stripped_digits);
        if !a.is_empty() {
            a
        } else {
            ui_icon_aliases(&kebab)
        }
    };
    for &alias in aliases {
        add(alias);
    }
    candidates
}

fn resolve_theme_ui_icon<'a>(icons: &'a ThemeIcons, export_name: &str) -> Option<&'a str> {
    if icons.ui.is_empty() {
        return None;
    }
    let ui = lowercase_icon_map(&icons.ui);
    for cand in ui_icon_name_candidates(export_name) {
        if let Some(&hit) = ui.get(&cand) {
            return Some(hit);
        }
    }
    None
}

fn resolve_theme_file_icon<'a>(
    icons: &'a ThemeIcons,
    path: &str,
    folder: bool,
    open: bool,
) -> Option<&'a str> {
    let files = lowercase_icon_map(&icons.files);
    let folders = lowercase_icon_map(&icons.folders);
    if files.is_empty() && folders.is_empty() {
        return None;
    }
    let clean = path.trim_end_matches(['/', '\\']);
    let name = clean
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(clean)
        .to_ascii_lowercase();

    if folder {
        if !folders.is_empty() {
            if !name.is_empty() {
                if open {
                    for k in [
                        format!("{name}:open"),
                        format!("{name}-open"),
                        format!("{name}_open"),
                        format!("folder-{name}-open"),
                    ] {
                        if let Some(&hit) = folders.get(&k) {
                            return Some(hit);
                        }
                    }
                }
                for k in [
                    name.clone(),
                    format!("folder-{name}"),
                    format!("folder_{name}"),
                ] {
                    if let Some(&hit) = folders.get(&k) {
                        return Some(hit);
                    }
                }
            }
            if open {
                for k in ["open", "default-open", "folder-open", "folder:open"] {
                    if let Some(&hit) = folders.get(k) {
                        return Some(hit);
                    }
                }
            }
            for k in ["default", "folder", "closed"] {
                if let Some(&hit) = folders.get(k) {
                    return Some(hit);
                }
            }
        }
        if files.is_empty() {
            return None;
        }
        if !name.is_empty() {
            if open {
                for k in [
                    format!("folder:{name}:open"),
                    format!("{name}:open"),
                    format!("folder-{name}-open"),
                    format!("folder_{name}_open"),
                ] {
                    if let Some(&hit) = files.get(&k) {
                        return Some(hit);
                    }
                }
            }
            for k in [
                format!("folder:{name}"),
                format!("folder-{name}"),
                format!("folder_{name}"),
                name,
            ] {
                if let Some(&hit) = files.get(&k) {
                    return Some(hit);
                }
            }
        }
        if open {
            for k in ["folder:open", "folder-open", "folder_open"] {
                if let Some(&hit) = files.get(k) {
                    return Some(hit);
                }
            }
        }
        return files
            .get("folder")
            .or_else(|| files.get("default-folder"))
            .copied();
    }

    if files.is_empty() {
        return None;
    }
    if !name.is_empty() {
        if let Some(&hit) = files
            .get(&format!("file:{name}"))
            .or_else(|| files.get(&name))
        {
            return Some(hit);
        }
        let mut search_from = 0;
        while let Some(rel_dot) = name[search_from..].find('.') {
            let dot = search_from + rel_dot;
            if dot + 1 >= name.len() {
                break;
            }
            let ext = &name[dot + 1..];
            if let Some(&hit) = files
                .get(ext)
                .or_else(|| files.get(&format!(".{ext}")))
                .or_else(|| files.get(&format!("ext:{ext}")))
            {
                return Some(hit);
            }
            search_from = dot + 1;
        }
    }
    files
        .get("file")
        .or_else(|| files.get("default"))
        .or_else(|| files.get("default-file"))
        .copied()
}

// ---------------------------------------------------------------------------
// Badges, native geometry, editor state, and syntax projection
// ---------------------------------------------------------------------------

fn is_shape_token(k: &str) -> bool {
    k == "radius"
        || k.starts_with("radius-")
        || k == "hairline"
        || k.starts_with("border-width")
        || k.starts_with("elevation-")
        || k.starts_with("blur-")
}

fn is_type_token(k: &str) -> bool {
    k.starts_with("type-")
        || k.starts_with("line-height-")
        || k.starts_with("letter-spacing-")
        || k.starts_with("weight-")
}

fn is_density_token(k: &str) -> bool {
    matches!(
        k,
        "spacing-scale"
            | "row-height"
            | "sidebar-row-height"
            | "button-height"
            | "card-header"
            | "top-bar"
            | "sheet-gap"
            | "composer-min"
    ) || k.starts_with("control-height")
}

fn theme_parts_of(theme: &Theme) -> Vec<&'static str> {
    let mut parts = Vec::new();
    let has_colors = theme.light.as_ref().is_some_and(|v| !v.colors.is_empty())
        || theme.dark.as_ref().is_some_and(|v| !v.colors.is_empty());
    if has_colors {
        parts.push("colors");
    }
    if theme.fonts.as_ref().is_some_and(|f| !f.is_empty()) {
        parts.push("fonts");
    }
    if theme.window.is_some() || theme.tokens.keys().any(|k| is_shape_token(k)) {
        parts.push("shape");
    }
    if theme.tokens.keys().any(|k| is_type_token(k)) {
        parts.push("type");
    }
    if theme.tokens.keys().any(|k| is_density_token(k)) {
        parts.push("density");
    }
    if theme
        .tokens
        .keys()
        .any(|k| !is_shape_token(k) && !is_type_token(k) && !is_density_token(k))
    {
        parts.push("components");
    }
    if theme.has_mix_part("backgrounds") {
        parts.push("background");
    }
    if theme.has_mix_part("fileIcons") {
        parts.push("icons");
    }
    if theme.has_mix_part("sounds") {
        parts.push("sounds");
    }
    if theme.has_mix_part("code") {
        parts.push("code");
    }
    parts
}

const GEOMETRY_TOKENS: &[&str] = &[
    "radius",
    "radius-card",
    "radius-modal",
    "radius-segments",
    "radius-segment",
    "switch-width",
    "switch-height",
    "switch-radius",
    "switch-thumb-radius",
    "button-radius",
    "button-radius-sm",
    "radius-xl",
    "code-block-radius",
    "composer-radius",
    "sidebar-item-radius",
    "message-user-radius",
    "message-user-padding-x",
    "message-user-padding-y",
    "message-user-border-width",
];

const PREVIEW_DIMENSIONS: &[&str] = &[
    "spacing-scale",
    "message-agent-radius",
    "message-agent-padding-x",
    "message-agent-padding-y",
    "message-agent-border-width",
    "composer-border-width",
    "code-block-border-width",
    "code-block-header-height",
    "status-dot-radius",
    "status-dot-size",
    "subagent-radius",
    "tab-height",
    "tab-radius",
    "radius-sm",
    "radius-md",
    "line-height-prose",
    "line-height-prose-user",
    "line-height-code",
    "border-width",
    "hairline",
];

fn native_geometry(
    tokens: &BTreeMap<String, ValueToken>,
    assets: &mut ThemeAssets,
) -> BTreeMap<String, f64> {
    let mut values = BTreeMap::new();
    for (key, val) in tokens {
        if key == "motion-none" {
            continue;
        }
        if GEOMETRY_TOKENS.contains(&key.as_str())
            && let ValueToken::Number(n) = val
            && n.is_finite()
        {
            values.insert(key.clone(), *n);
        } else {
            assets.add_unsupported("styleTokens");
        }
    }
    if let Some(&base) = values.get("radius") {
        values.entry("radius-card".into()).or_insert(base * 2.0);
        values.entry("radius-modal".into()).or_insert(base * 2.0);
        values
            .entry("radius-segments".into())
            .or_insert((base * 4.0) / 3.0);
        values.entry("radius-segment".into()).or_insert(base);
        values.entry("switch-radius".into()).or_insert(base);
        values
            .entry("code-block-radius".into())
            .or_insert(base * 1.6);
        values
            .entry("composer-radius".into())
            .or_insert((base * 8.0) / 3.0);
        values
            .entry("sidebar-item-radius".into())
            .or_insert((base * 4.0) / 3.0);
        let btn_fallback = values.get("radius-xl").copied().unwrap_or(base * 1.6);
        values.entry("button-radius".into()).or_insert(btn_fallback);
        values
            .entry("button-radius-sm".into())
            .or_insert((base * 7.0) / 6.0);
    }
    if let Some(&xl) = values.get("radius-xl") {
        values.entry("button-radius".into()).or_insert(xl);
    }
    if let Some(&card) = values.get("radius-card") {
        values.entry("message-user-radius".into()).or_insert(card);
    }
    if let Some(&track) = values.get("switch-radius") {
        values
            .entry("switch-thumb-radius".into())
            .or_insert((track - 1.5).max(0.0));
    }
    if let Some(ValueToken::Number(spacing)) = tokens.get("spacing-scale")
        && spacing.is_finite()
    {
        values
            .entry("message-user-padding-x".into())
            .or_insert(14.0 * spacing);
        values
            .entry("message-user-padding-y".into())
            .or_insert(8.0 * spacing);
    }
    values
}

fn project_colors(
    theme: Option<&Theme>,
    mode: ThemeMode,
    mut assets: Option<&mut ThemeAssets>,
    preview: bool,
) -> BTreeMap<String, u32> {
    let mut palette = BTreeMap::new();
    let mut valid = BTreeMap::new();
    let source = if preview {
        theme_colors(theme, mode)
    } else {
        theme
            .and_then(|t| t.variant(mode))
            .map(|v| v.colors.clone())
            .unwrap_or_default()
    };
    for (token, value) in &source {
        if !is_theme_token(token) {
            continue;
        }
        let plain = parse_color(value);
        let grad = if plain.is_none() && is_theme_background_token(token) {
            parse_gradient_fallback(value)
        } else {
            None
        };
        let Some(resolved) = plain.or(grad) else {
            continue;
        };
        if grad.is_some()
            && let Some(a) = assets.as_deref_mut()
        {
            a.add_unsupported("gradient");
        }
        palette.insert(token.clone(), packed_rgba(resolved));
        valid.insert(token.clone(), value.clone());
    }
    for (token, from) in theme_fallbacks(&valid) {
        if let Some(&color) = palette.get(from) {
            palette.insert(token.to_owned(), color);
        }
    }
    palette
}

fn syntax_colors(
    profile: &Path,
    store: &LoadedThemeStore,
    owner: &str,
    code: Option<&str>,
    mode: ThemeMode,
    surface: Option<u32>,
    assets: &mut ThemeAssets,
) -> Value {
    let mut output = Map::new();
    let Some(code) = code else {
        return Value::Object(output);
    };
    let bg = match surface {
        None => default_code_block_bg(mode),
        Some(packed) => Rgba {
            r: ((packed >> 24) & 0xff) as f64 / 255.0,
            g: ((packed >> 16) & 0xff) as f64 / 255.0,
            b: ((packed >> 8) & 0xff) as f64 / 255.0,
            a: 1.0,
        },
    };
    let mut add = |key: &str, fg: Option<&str>, font_style: Option<&str>| {
        let color = fg.and_then(parse_color);
        let words: Vec<&str> = font_style
            .map(|s| s.split(' ').filter(|w| !w.is_empty()).collect())
            .unwrap_or_default();
        if color.is_none() && words.is_empty() {
            return;
        }
        let mut entry = Map::new();
        if let Some(c) = color {
            entry.insert(
                "color".into(),
                Value::from(packed_rgba(lift_color_contrast(c, bg, MIN_CONTRAST_AA))),
            );
        }
        entry.insert("bold".into(), Value::Bool(words.contains(&"bold")));
        entry.insert("italic".into(), Value::Bool(words.contains(&"italic")));
        output.insert(key.to_owned(), Value::Object(entry));
    };

    if code.starts_with("assets/") {
        let Ok((bytes, _)) = read_package_asset_bytes(profile, store, owner, code, CODE_ONLY)
        else {
            assets.add_unsupported("code");
            return Value::Object(output);
        };
        let Ok(raw) = serde_json::from_slice::<Value>(&bytes) else {
            assets.add_unsupported("code");
            return Value::Object(output);
        };
        let Some(sanitized) = sanitize_package_code_theme(&raw) else {
            assets.add_unsupported("code");
            return Value::Object(output);
        };
        add("editor", sanitized.fg.as_deref(), None);
        add("gutter", sanitized.gutter.as_deref(), None);
        for (i, &name) in SYNTAX_KEYS.iter().enumerate() {
            add(name, sanitized.roles[i].as_deref(), None);
        }
    } else if let Some(preset) = find_code_preset(code) {
        if !preset.2.is_empty() {
            add("editor", Some(preset.2), None);
        }
        if !preset.3.is_empty() {
            add("gutter", Some(preset.3), None);
        }
        for (i, &name) in SYNTAX_KEYS.iter().enumerate() {
            let spec_str = preset.4[i];
            if spec_str.is_empty() {
                continue;
            }
            let mut parts: Vec<&str> = spec_str.split(' ').collect();
            let fg = if parts.first().is_some_and(|p| p.starts_with('#')) {
                Some(parts.remove(0))
            } else {
                None
            };
            let style = if parts.is_empty() {
                None
            } else {
                Some(parts.join(" "))
            };
            add(name, fg, style.as_deref());
        }
    } else {
        assets.add_unsupported("code");
    }
    Value::Object(output)
}

fn match_inline_preset(tweak: Option<&ThemeTweak>, mode: ThemeMode) -> &'static str {
    let colors = tweak.and_then(|t| t.variant(mode)).map(|v| &v.colors);
    let fg = colors
        .and_then(|c| c.get("code-inline"))
        .map(String::as_str);
    let bg = colors
        .and_then(|c| c.get("bg-code-inline"))
        .map(String::as_str);
    if fg.is_none() && bg.is_none() {
        return "theme";
    }
    for preset in INLINE_CODE_PRESETS {
        let (pfg, pbg) = preset.pair(mode);
        if same_parsed_color(fg, Some(pfg)) && same_parsed_color(bg, Some(pbg)) {
            return preset.id;
        }
    }
    "custom"
}

fn theme_editor_json(theme: Option<&Theme>, tweak: Option<&ThemeTweak>) -> Value {
    let mut faces = Vec::new();
    if let Some(f) = theme.and_then(|t| t.fonts.as_ref()) {
        for face in &f.faces {
            if !faces.contains(&face.family) {
                faces.push(face.family.clone());
            }
        }
    }
    let mode_state = |mode: ThemeMode| {
        let variant_tweak = tweak.and_then(|t| t.variant(mode));
        let code = variant_tweak
            .and_then(|v| v.code.as_ref())
            .and_then(|opt| opt.as_deref())
            .filter(|c| is_code_preset(c));

        let own_colors = theme.and_then(|t| t.variant(mode)).map(|v| &v.colors);
        let surface = own_colors
            .and_then(|c| c.get("bg-app"))
            .map(String::as_str)
            .unwrap_or_else(|| builtin_token_value(mode, "bg-app").unwrap_or("#ffffff"));
        let fg = own_colors
            .and_then(|c| c.get("code-inline"))
            .map(String::as_str)
            .unwrap_or_else(|| builtin_token_value(mode, "code-inline").unwrap_or("#a8431c"));
        let bg = own_colors
            .and_then(|c| c.get("bg-code-inline"))
            .map(String::as_str)
            .unwrap_or_else(|| {
                builtin_token_value(mode, "bg-code-inline").unwrap_or("rgb(242 88 27 / 10%)")
            });

        let contrast = inline_code_contrast_ratio(fg, bg, surface);
        let mut inline = Map::new();
        inline.insert(
            "preset".into(),
            Value::String(match_inline_preset(tweak, mode).to_owned()),
        );
        inline.insert("fg".into(), Value::String(fg.to_owned()));
        inline.insert("bg".into(), Value::String(bg.to_owned()));
        inline.insert(
            "foreground".into(),
            Value::String(color_to_picker_hex(fg, surface)),
        );
        inline.insert(
            "background".into(),
            Value::String(color_to_picker_hex(bg, surface)),
        );
        if let Some((ratio, meets)) = contrast {
            inline.insert("ratio".into(), json!(ratio));
            inline.insert("meets".into(), Value::Bool(meets));
        }

        let layers = theme.and_then(|t| t.resolve_backgrounds(mode));
        let mut backgrounds = Map::new();
        for region in ThemeBackgroundRegion::ALL {
            let Some(layer) = layers.as_ref().and_then(|l| l.get(&region)) else {
                continue;
            };
            let overridden = variant_tweak
                .and_then(|v| v.backgrounds.get(&region))
                .and_then(|opt| opt.as_ref())
                .and_then(|p| p.src.as_ref())
                .is_some()
                || tweak
                    .and_then(|t| t.backgrounds.get(&region))
                    .and_then(|opt| opt.as_ref())
                    .and_then(|p| p.src.as_ref())
                    .is_some();
            backgrounds.insert(
                region.as_str().into(),
                json!({
                    "fit": layer.fit.as_deref().unwrap_or("cover"),
                    "blur": layer.blur.unwrap_or(0.0),
                    "overlayOpacity": if layer.overlay.is_some() {
                        layer.overlay_opacity.unwrap_or(0.5)
                    } else {
                        0.0
                    },
                    "overridden": overridden,
                }),
            );
        }

        let mut m = Map::new();
        if let Some(c) = code {
            m.insert("code".into(), Value::String(c.to_owned()));
        }
        m.insert("inline".into(), Value::Object(inline));
        m.insert("backgrounds".into(), Value::Object(backgrounds));
        Value::Object(m)
    };

    let mut out = Map::new();
    if let Some(prose) = tweak
        .and_then(|t| t.fonts.as_ref())
        .and_then(|f| f.prose.as_ref())
    {
        out.insert("prose".into(), Value::String(prose.clone()));
    }
    out.insert(
        "faces".into(),
        Value::Array(faces.into_iter().map(Value::String).collect()),
    );
    out.insert("light".into(), mode_state(ThemeMode::Light));
    out.insert("dark".into(), mode_state(ThemeMode::Dark));
    Value::Object(out)
}

fn project_entry(store: &LoadedThemeStore, item: Option<&InstalledTheme>, locale: &str) -> Value {
    let id = item.map_or(BUILTIN_THEME_ID, |i| i.id.as_str());
    let effective = store.effective_theme(id, true);
    let mut issues = effective
        .as_ref()
        .map(|t| theme_contrast(Some(t)))
        .unwrap_or_default();
    issues.sort_by(|a, b| a.ratio.total_cmp(&b.ratio));

    let preview_swatch = |mode: ThemeMode| {
        let palette = project_colors(effective.as_ref(), mode, None, false);
        let mut obj = Map::new();
        for &key in PREVIEW_TOKENS.iter().chain(std::iter::once(&"control-on")) {
            if let Some(&val) = palette.get(key) {
                obj.insert(key.to_owned(), Value::from(val));
            }
        }
        Value::Object(obj)
    };

    let badges: Vec<Value> = match (item, effective.as_ref()) {
        (Some(_), Some(eff)) => theme_parts_of(eff)
            .into_iter()
            .take(4)
            .map(|p| Value::String(p.to_owned()))
            .collect(),
        _ => Vec::new(),
    };
    let source = match item {
        None => "builtin",
        Some(i) if i.marketplace.is_some() => "marketplace",
        Some(i) if i.github.is_some() => "github",
        Some(_) => "file",
    };
    let parts: Vec<Value> = match effective.as_ref() {
        Some(eff) => ["backgrounds", "fileIcons", "sounds", "code"]
            .into_iter()
            .filter(|p| eff.has_mix_part(p))
            .map(|p| Value::String(p.to_owned()))
            .collect(),
        None => Vec::new(),
    };
    let has_app_or_tray = effective.as_ref().is_some_and(|eff| {
        for mode in ThemeMode::ALL {
            if let Some(ic) = eff.resolve_icons(mode)
                && (ic.app.is_some() || ic.tray.is_some())
            {
                return true;
            }
        }
        false
    });
    let tweak_entry = store.tweaks.get(id);
    let pinned = effective
        .as_ref()
        .and_then(Theme::pinned_mode)
        .map(|m| Value::String(m.as_str().to_owned()))
        .unwrap_or(Value::Null);

    let options: Vec<Value> = item
        .map(|i| {
            i.theme
                .options
                .iter()
                .map(|opt| {
                    let stored_opt = tweak_entry.and_then(|t| t.tweak.options.get(opt.id()));
                    match opt {
                        ThemeOption::Choice {
                            id: oid,
                            label,
                            description,
                            default,
                            choices,
                        } => {
                            let val = stored_opt
                                .map(|v| v.to_json())
                                .unwrap_or_else(|| Value::String(default.clone()));
                            let choice_rows: Vec<Value> = choices
                                .iter()
                                .map(|c| {
                                    json!({
                                        "value": c.value,
                                        "label": c.label.resolve(locale),
                                    })
                                })
                                .collect();
                            json!({
                                "id": oid,
                                "type": "choice",
                                "label": label.resolve(locale),
                                "description": description.as_ref().map_or_else(String::new, |d| d.resolve(locale)),
                                "value": val,
                                "default": default,
                                "choices": choice_rows,
                            })
                        }
                        ThemeOption::Toggle {
                            id: oid,
                            label,
                            description,
                            default,
                            ..
                        } => {
                            let val = stored_opt
                                .map(|v| v.to_json())
                                .unwrap_or(Value::Bool(*default));
                            json!({
                                "id": oid,
                                "type": "toggle",
                                "label": label.resolve(locale),
                                "description": description.as_ref().map_or_else(String::new, |d| d.resolve(locale)),
                                "value": val,
                                "default": default,
                            })
                        }
                        ThemeOption::Range {
                            id: oid,
                            label,
                            description,
                            default,
                            min,
                            max,
                            step,
                            unit,
                            ..
                        } => {
                            let val = stored_opt
                                .map(|v| v.to_json())
                                .unwrap_or_else(|| json!(default));
                            let mut row = Map::new();
                            row.insert("id".into(), Value::String(oid.clone()));
                            row.insert("type".into(), Value::String("range".into()));
                            row.insert("label".into(), Value::String(label.resolve(locale)));
                            row.insert(
                                "description".into(),
                                Value::String(
                                    description
                                        .as_ref()
                                        .map_or_else(String::new, |d| d.resolve(locale)),
                                ),
                            );
                            row.insert("value".into(), val);
                            row.insert("default".into(), json!(default));
                            row.insert("min".into(), json!(min));
                            row.insert("max".into(), json!(max));
                            row.insert("step".into(), json!(step.unwrap_or(1.0)));
                            if let Some(u) = unit {
                                row.insert("unit".into(), Value::String(u.clone()));
                            }
                            Value::Object(row)
                        }
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    let mut out = Map::new();
    out.insert("id".into(), Value::String(id.to_owned()));
    out.insert(
        "name".into(),
        Value::String(item.map_or_else(|| "Kettu".to_owned(), |i| i.theme.name.clone())),
    );
    if let Some(v) = item.and_then(|i| i.theme.author.as_ref()) {
        out.insert("author".into(), Value::String(v.clone()));
    }
    if let Some(v) = item.and_then(|i| i.theme.license.as_ref()) {
        out.insert("license".into(), Value::String(v.clone()));
    }
    if let Some(v) = item.and_then(|i| i.theme.version.as_ref()) {
        out.insert("version".into(), Value::String(v.clone()));
    }
    if let Some(v) = item.and_then(|i| i.theme.description.as_ref()) {
        out.insert("description".into(), Value::String(v.clone()));
    }
    if let Some(v) = item.and_then(|i| i.github.as_ref()).map(|g| &g.repo) {
        out.insert("repo".into(), Value::String(v.clone()));
    }
    out.insert("badges".into(), Value::Array(badges));
    out.insert("source".into(), Value::String(source.to_owned()));
    out.insert("parts".into(), Value::Array(parts));
    out.insert("icons".into(), Value::Bool(has_app_or_tray));
    out.insert("tweaked".into(), Value::Bool(tweak_entry.is_some()));
    out.insert("hasCss".into(), Value::Bool(false));
    out.insert("packageCss".into(), Value::Bool(false));
    out.insert("hasComponents".into(), Value::Bool(false));
    out.insert("componentsCount".into(), Value::from(0));
    out.insert("componentProblemsCount".into(), Value::from(0));
    out.insert(
        "contrast".into(),
        Value::Array(issues.iter().take(10).map(|i| i.to_json()).collect()),
    );
    out.insert("contrastCount".into(), Value::from(issues.len()));
    out.insert(
        "editor".into(),
        theme_editor_json(effective.as_ref(), tweak_entry.map(|t| &t.tweak)),
    );
    out.insert("light".into(), preview_swatch(ThemeMode::Light));
    out.insert("dark".into(), preview_swatch(ThemeMode::Dark));
    out.insert("pinned".into(), pinned);
    out.insert("options".into(), Value::Array(options));
    Value::Object(out)
}

fn add_icon_map(
    assets: &mut ThemeAssets,
    owner_id: &str,
    map: Option<&BTreeMap<String, String>>,
) -> Result<Map<String, Value>, &'static str> {
    let mut out = Map::new();
    if let Some(map) = map {
        for (name, path) in map {
            if let Some(id) = assets.add(owner_id, Some(path.as_str()), IMAGE_AND_SVG)? {
                out.insert(name.trim().to_ascii_lowercase(), Value::from(id));
            }
        }
    }
    Ok(out)
}

/// Projects the full native GPUI `wire.rs::Manifest` and its indexed resource
/// reference table (`ThemeAssets`).
pub(super) fn project_native_themes(
    profile: &Path,
    store: &LoadedThemeStore,
    appearance: Option<&Value>,
    locale: &str,
    icon_names: &[String],
    preview_id: Option<&str>,
    safe_mode_reason: Option<&str>,
) -> Result<(Value, ThemeAssets), &'static str> {
    let mut assets = ThemeAssets::default();
    let installed_ids = store.installed_ids();
    let preview = preview_id.is_some();
    let safe_active = !preview && safe_mode_reason.is_some();

    let appearance_chosen = appearance
        .and_then(|a| a.get("colorTheme"))
        .and_then(Value::as_str)
        .filter(|id| is_theme_id(id))
        .unwrap_or(BUILTIN_THEME_ID);
    let chosen = if safe_active {
        BUILTIN_THEME_ID
    } else {
        preview_id.unwrap_or(appearance_chosen)
    };
    let fallback =
        !preview && !safe_active && chosen != BUILTIN_THEME_ID && !installed_ids.contains(chosen);
    let owner = if fallback || safe_active {
        BUILTIN_THEME_ID
    } else {
        chosen
    };
    let theme = if fallback || safe_active {
        None
    } else {
        store.effective_theme(owner, true)
    };

    let mix = read_theme_mix(if preview || safe_active {
        None
    } else {
        appearance
    });
    let (bg_owner, bg_tweaks) = resolve_mix_owner(chosen, &mix.backgrounds, &installed_ids);
    let bg_theme = store.effective_theme(bg_owner, bg_tweaks);
    let (sound_owner, sound_tweaks) = resolve_mix_owner(chosen, &mix.sounds, &installed_ids);
    let sound_theme = store.effective_theme(sound_owner, sound_tweaks);
    let (file_owner, file_tweaks) = resolve_mix_owner(chosen, &mix.file_icons, &installed_ids);
    let file_theme = store.effective_theme(file_owner, file_tweaks);
    let (code_owner, code_tweaks) = resolve_mix_owner(chosen, &mix.code, &installed_ids);
    let code_theme = store.effective_theme(code_owner, code_tweaks);

    let mut sound_ids = Map::new();
    if !preview {
        for &scenario in NOTIFICATION_SOUND_SCENARIOS {
            let src = sound_theme
                .as_ref()
                .and_then(|t| t.sounds.get(scenario))
                .map(String::as_str);
            let id = assets.add(sound_owner, src, AUDIO_ONLY)?;
            sound_ids.insert(scenario.to_owned(), id.map_or(Value::Null, Value::from));
        }
    }

    let mut font_faces = Vec::new();
    if let Some(f) = theme.as_ref().and_then(|t| t.fonts.as_ref()) {
        for face in &f.faces {
            let id = assets.add(owner, Some(face.src.as_str()), FONT_ONLY)?;
            font_faces.push(json!({
                "family": face.family,
                "id": id,
            }));
        }
    }
    let mut fonts = Map::new();
    if let Some(f) = theme.as_ref().and_then(|t| t.fonts.as_ref()) {
        if let Some(v) = &f.ui {
            fonts.insert("ui".into(), Value::String(v.clone()));
        }
        if let Some(v) = &f.prose {
            fonts.insert("prose".into(), Value::String(v.clone()));
        }
        if let Some(v) = &f.code {
            fonts.insert("code".into(), Value::String(v.clone()));
        }
        if let Some(v) = &f.heading {
            fonts.insert("heading".into(), Value::String(v.clone()));
        }
    }
    fonts.insert("faces".into(), Value::Array(font_faces));

    let mut preview_issues = if preview {
        theme_contrast(theme.as_ref())
    } else {
        Vec::new()
    };
    preview_issues.sort_by(|a, b| a.ratio.total_cmp(&b.ratio));

    let mut build_variant = |mode: ThemeMode| -> Result<Value, &'static str> {
        let own_icons = theme.as_ref().and_then(|t| t.resolve_icons(mode));
        let with_files = file_theme.as_ref().and_then(|t| t.resolve_icons(mode));

        let mut ui = Map::new();
        if let Some(ic) = own_icons.as_ref()
            && !ic.ui.is_empty()
        {
            for name in icon_names {
                if let Some(path) = resolve_theme_ui_icon(ic, name)
                    && let Some(id) = assets.add(owner, Some(path), IMAGE_AND_SVG)?
                {
                    ui.insert(name.clone(), Value::from(id));
                }
            }
        }

        let layers = bg_theme.as_ref().and_then(|t| t.resolve_backgrounds(mode));
        let mut pictures = Map::new();
        for region in ThemeBackgroundRegion::ALL {
            let Some(layer) = layers.as_ref().and_then(|l| l.get(&region)) else {
                continue;
            };
            let Some(id) = assets.add(bg_owner, Some(layer.src.as_str()), IMAGE_AND_SVG)? else {
                continue;
            };
            let overlay = layer
                .overlay
                .as_deref()
                .and_then(parse_color)
                .map(packed_rgba);
            pictures.insert(
                region.as_str().into(),
                json!({
                    "id": id,
                    "fit": layer.fit.as_deref().unwrap_or("cover"),
                    "position": layer.position.as_deref().unwrap_or("center"),
                    "overlay": overlay,
                    "overlayOpacity": layer.overlay_opacity.unwrap_or(0.5),
                    "opacity": layer.opacity.unwrap_or(1.0),
                    "blur": layer.blur.unwrap_or(0.0),
                }),
            );
        }

        if let Some(frame) = theme.as_ref().and_then(|t| t.resolve_window(mode))
            && frame.material.as_deref().is_some_and(|m| m != "none")
        {
            assets.add_unsupported("material");
        }

        let syntax_ref = code_theme
            .as_ref()
            .and_then(|t| t.variant(mode))
            .and_then(|v| v.code.as_deref());
        let syntax_is_file = syntax_ref.is_some_and(|s| s.starts_with("assets/"));
        let palette = project_colors(theme.as_ref(), mode, Some(&mut assets), preview);

        let mut merged_tokens = theme.as_ref().map(|t| t.tokens.clone()).unwrap_or_default();
        if let Some(v) = theme.as_ref().and_then(|t| t.variant(mode)) {
            for (k, val) in &v.tokens {
                merged_tokens.insert(k.clone(), val.clone());
            }
        }
        let mut values = native_geometry(&merged_tokens, &mut assets);
        if preview {
            for &token in PREVIEW_DIMENSIONS {
                if let Some(ValueToken::Number(n)) = merged_tokens.get(token)
                    && n.is_finite()
                {
                    values.insert(token.to_owned(), *n);
                }
            }
        }

        let (files_map, folders_map) = if preview {
            let mut fm = Map::new();
            if let Some(ic) = with_files.as_ref()
                && let Some(path) = resolve_theme_file_icon(ic, "theme.json", false, false)
                && let Some(id) = assets.add(file_owner, Some(path), IMAGE_AND_SVG)?
            {
                fm.insert("theme.json".into(), Value::from(id));
            }
            let mut dm = Map::new();
            if let Some(ic) = with_files.as_ref()
                && let Some(path) = resolve_theme_file_icon(ic, "src", true, true)
                && let Some(id) = assets.add(file_owner, Some(path), IMAGE_AND_SVG)?
            {
                dm.insert("src".into(), Value::from(id));
            }
            (fm, dm)
        } else {
            (
                add_icon_map(
                    &mut assets,
                    file_owner,
                    with_files.as_ref().map(|i| &i.files),
                )?,
                add_icon_map(
                    &mut assets,
                    file_owner,
                    with_files.as_ref().map(|i| &i.folders),
                )?,
            )
        };

        let app_icon = if mix.app_icon {
            assets.add(
                owner,
                own_icons.as_ref().and_then(|i| i.app.as_deref()),
                IMAGE_AND_SVG,
            )?
        } else {
            None
        };
        let tray_icon = if mix.tray_icon {
            assets.add(
                owner,
                own_icons.as_ref().and_then(|i| i.tray.as_deref()),
                IMAGE_AND_SVG,
            )?
        } else {
            None
        };
        let cover = if preview {
            assets.add(
                owner,
                theme.as_ref().and_then(|t| t.preview_asset(mode)),
                IMAGE_AND_SVG,
            )?
        } else {
            None
        };
        let syntax = if preview {
            json!({})
        } else {
            syntax_colors(
                profile,
                store,
                code_owner,
                syntax_ref,
                mode,
                palette.get("bg-code-block").copied(),
                &mut assets,
            )
        };

        let mut colors_json = Map::new();
        for (k, v) in palette {
            colors_json.insert(k, Value::from(v));
        }
        let mut values_json = Map::new();
        for (k, v) in values {
            values_json.insert(k, json!(v));
        }

        let mut out = Map::new();
        out.insert("colors".into(), Value::Object(colors_json));
        out.insert("values".into(), Value::Object(values_json));
        if preview {
            if let Some(ValueToken::Text(cursor)) = merged_tokens.get("terminal-cursor-style") {
                out.insert("cursor".into(), Value::String(cursor.clone()));
            }
            let mode_issues: Vec<&super::colors::ContrastIssue> = preview_issues
                .iter()
                .filter(|item| item.mode == mode)
                .collect();
            out.insert(
                "contrast".into(),
                Value::Array(mode_issues.iter().take(6).map(|i| i.to_json()).collect()),
            );
            out.insert("contrastCount".into(), Value::from(mode_issues.len()));
            let darken_regions: Vec<Value> = if !mode_issues.is_empty() {
                if let Some(l) = layers.as_ref() {
                    ThemeBackgroundRegion::ALL
                        .into_iter()
                        .filter(|r| l.contains_key(r))
                        .map(|r| Value::String(r.as_str().to_owned()))
                        .collect()
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            };
            out.insert("darken".into(), Value::Array(darken_regions));
        }
        out.insert("cover".into(), cover.map_or(Value::Null, Value::from));
        out.insert(
            "reduceMotion".into(),
            Value::Bool(
                merged_tokens.get("motion-none") == Some(&ValueToken::Text("on".to_owned())),
            ),
        );
        out.insert("backgrounds".into(), Value::Object(pictures));
        out.insert("app".into(), app_icon.map_or(Value::Null, Value::from));
        out.insert("tray".into(), tray_icon.map_or(Value::Null, Value::from));
        out.insert("ui".into(), Value::Object(ui));
        out.insert("files".into(), Value::Object(files_map));
        out.insert("folders".into(), Value::Object(folders_map));
        out.insert(
            "code".into(),
            if syntax_is_file {
                Value::Null
            } else {
                syntax_ref.map_or(Value::Null, |s| Value::String(s.to_owned()))
            },
        );
        out.insert("syntax".into(), syntax);
        Ok(Value::Object(out))
    };

    let light = build_variant(ThemeMode::Light)?;
    let dark = build_variant(ThemeMode::Dark)?;

    let installed_entries: Vec<Value> = if preview {
        vec![json!({
            "id": BUILTIN_THEME_ID,
            "name": "Kettu",
            "source": "builtin",
        })]
    } else {
        let mut list = Vec::with_capacity(store.installed.len() + 1);
        list.push(project_entry(store, None, locale));
        for item in &store.installed {
            list.push(project_entry(store, Some(item), locale));
        }
        list
    };

    let pinned = theme
        .as_ref()
        .and_then(Theme::pinned_mode)
        .map(|m| Value::String(m.as_str().to_owned()))
        .unwrap_or(Value::Null);

    let mut manifest = json!({
        "generation": 1,
        "chosen": chosen,
        "mix": mix.to_json(),
        "fallback": fallback,
        "pinned": pinned,
        "name": theme.as_ref().map_or("Kettu", |t| t.name.as_str()),
        "installed": installed_entries,
        "codeChoices": if preview { Vec::new() } else { code_choices_json() },
        "failedCount": 0,
        "fonts": Value::Object(fonts),
        "sounds": Value::Object(sound_ids),
        "light": light,
        "dark": dark,
        "assetCount": assets.len(),
        "unsupported": assets.unsupported,
    });
    if let Some(reason) = safe_mode_reason
        && !preview
        && let Some(obj) = manifest.as_object_mut()
    {
        obj.insert(
            "safeMode".into(),
            json!({ "active": true, "reason": reason }),
        );
    }

    Ok((manifest, assets))
}

/// Builds the standalone JSON theme file returned by `themeExport`, matching
/// `live-theme-colors.ts::themeFile` and `ThemeStore::exportName`.
pub(super) fn export_theme_file(
    effective: Option<&Theme>,
    is_builtin: bool,
) -> Result<Value, &'static str> {
    let name = if is_builtin {
        "My Theme".to_owned()
    } else {
        effective
            .map(|t| t.name.clone())
            .unwrap_or_else(|| "My Theme".to_owned())
    };
    if theme_slug(&name) == BUILTIN_THEME_ID {
        return Err("invalid_request");
    }

    // Standalone JSON export cannot reference external package assets (fonts.faces
    // or package code JSON files), matching `parseStandaloneThemeFile`.
    if let Some(t) = effective {
        if t.fonts.as_ref().is_some_and(|f| !f.faces.is_empty()) {
            return Err("invalid_request");
        }
        for mode in ThemeMode::ALL {
            if let Some(code) = t.variant(mode).and_then(|v| v.code.as_deref())
                && code.starts_with("assets/")
            {
                return Err("invalid_request");
            }
        }
    }

    let mut file = Map::new();
    file.insert("kettuTheme".into(), Value::from(THEME_FORMAT));
    file.insert("name".into(), Value::String(name.clone()));
    if let Some(t) = effective {
        if let Some(author) = &t.author {
            file.insert("author".into(), Value::String(author.clone()));
        }
        if let Some(version) = &t.version {
            file.insert("version".into(), Value::String(version.clone()));
        }
        if let Some(fonts) = &t.fonts
            && !fonts.is_empty()
        {
            file.insert("fonts".into(), fonts.to_json());
        }
    }

    let modes: Vec<ThemeMode> = match effective {
        Some(t) => ThemeMode::ALL
            .into_iter()
            .filter(|&m| t.has_mode(m))
            .collect(),
        None => ThemeMode::ALL.to_vec(),
    };
    for mode in modes {
        let mut var_obj = Map::new();
        if let Some(code) = effective
            .and_then(|t| match mode {
                ThemeMode::Light => t.light.as_ref(),
                ThemeMode::Dark => t.dark.as_ref(),
            })
            .and_then(|v| v.code.as_ref())
        {
            var_obj.insert("code".into(), Value::String(code.clone()));
        }
        let resolved = theme_colors(effective, mode);
        let mut colors_obj = Map::new();
        for &(token, _, _) in BUILTIN_TOKENS {
            if let Some(val) = resolved.get(token) {
                colors_obj.insert(token.to_owned(), Value::String(val.clone()));
            }
        }
        var_obj.insert("colors".into(), Value::Object(colors_obj));
        file.insert(mode.as_str().into(), Value::Object(var_obj));
    }

    let mut text =
        serde_json::to_string_pretty(&Value::Object(file)).map_err(|_| "invalid_request")?;
    text.push('\n');
    Ok(json!({
        "exported": {
            "name": name,
            "text": text,
        }
    }))
}
