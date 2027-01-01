//! Persisted custom theme, package asset, tweak, and `theme-sources.json`
//! loader, validator, merger, and atomic writer for the local desktop settings
//! service.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use unicode_normalization::UnicodeNormalization;

use super::super::persist::{REQUEST_FAILED, write_file_atomic};
use super::super::{is_regular_single_link_file, is_symlink_or_reparse, is_theme_id};
use super::colors::{
    ThemeMode, is_theme_background_token, is_theme_token, parse_color, parse_gradient_fallback,
    parse_length_px_value, parse_theme_shadow,
};

pub(super) const BUILTIN_THEME_ID: &str = "kettu";
pub(super) const THEME_FORMAT: u8 = 2;
pub(super) const THEME_TWEAK_VERSION: u8 = 1;
pub(super) const THEME_MAX_BYTES: usize = 256 * 1024;
pub(super) const THEME_PACKAGE_MAX_BYTES: usize = 25 * 1024 * 1024;
pub(super) const THEME_PACKAGE_MAX_FILES: usize = 500;
const THEME_README_MAX_BYTES: usize = 128 * 1024;
const LISTING_FILE_MAX_BYTES: usize = 16 * 1024;
const MAX_THEME_SOURCES_BYTES: u64 = 512 * 1024;
const MAX_FOLDER_DEPTH: usize = 16;
const MAX_NAME: usize = 64;
const MAX_AUTHOR: usize = 100;
const MAX_VERSION: usize = 32;
const MAX_LICENSE: usize = 64;
const MAX_DESCRIPTION: usize = 280;
const MAX_COLOR: usize = 100;
const MAX_SLUG: usize = 48;
const MAX_FONT_FACES: usize = 16;
const MAX_ICON_MAP: usize = 256;
const MAX_OPTIONS: usize = 8;
const MAX_OPTION_CHOICES: usize = 12;
const MAX_OPTION_LABEL: usize = 64;
const MAX_OPTION_DESCRIPTION: usize = 160;
const MAX_OPTION_UNIT: usize = 8;
const MAX_OPTION_LOCALES: usize = 16;
const MAX_TWEAK_OPTIONS: usize = 32;

pub(super) const THEME_TWEAK_ASSET_PREFIX: &str = "assets/tweaks/";

pub(super) const BUNDLED_UI_FONTS: &[&str] =
    &["system", "inter", "source-serif-4", "jetbrains-mono"];
pub(super) const BUNDLED_PROSE_FONTS: &[&str] =
    &["system", "inter", "source-serif-4", "jetbrains-mono"];
pub(super) const BUNDLED_CODE_FONTS: &[&str] = &["system", "jetbrains-mono"];

pub(super) const NOTIFICATION_SOUND_SCENARIOS: &[&str] =
    &["approval", "turnEnded", "bot", "subtask", "error"];
pub(super) const THEME_BACKGROUND_FITS: &[&str] = &["cover", "contain", "fill", "tile"];
const THEME_WINDOW_MATERIALS: &[&str] = &[
    "none",
    "acrylic",
    "mica",
    "vibrancy",
    "sidebar",
    "under-window",
    "hud",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum AssetKind {
    Image,
    Svg,
    Video,
    Font,
    Audio,
    Code,
}

impl AssetKind {
    pub(super) fn max_bytes(self) -> usize {
        match self {
            AssetKind::Image => 5 * 1024 * 1024,
            AssetKind::Svg => 512 * 1024,
            AssetKind::Video => 15 * 1024 * 1024,
            AssetKind::Font => 4 * 1024 * 1024,
            AssetKind::Audio => 2 * 1024 * 1024,
            AssetKind::Code => 512 * 1024,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum ThemeBackgroundRegion {
    Window,
    Sidebar,
    Thread,
    Composer,
}

impl ThemeBackgroundRegion {
    pub(super) const ALL: [ThemeBackgroundRegion; 4] = [
        ThemeBackgroundRegion::Window,
        ThemeBackgroundRegion::Sidebar,
        ThemeBackgroundRegion::Thread,
        ThemeBackgroundRegion::Composer,
    ];

    pub(super) fn as_str(self) -> &'static str {
        match self {
            ThemeBackgroundRegion::Window => "window",
            ThemeBackgroundRegion::Sidebar => "sidebar",
            ThemeBackgroundRegion::Thread => "thread",
            ThemeBackgroundRegion::Composer => "composer",
        }
    }

    pub(super) fn parse(s: &str) -> Option<Self> {
        match s {
            "window" => Some(ThemeBackgroundRegion::Window),
            "sidebar" => Some(ThemeBackgroundRegion::Sidebar),
            "thread" => Some(ThemeBackgroundRegion::Thread),
            "composer" => Some(ThemeBackgroundRegion::Composer),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum ValueToken {
    Number(f64),
    Text(String),
}

impl ValueToken {
    pub(super) fn to_json(&self) -> Value {
        match self {
            ValueToken::Number(n) => json!(n),
            ValueToken::Text(s) => Value::String(s.clone()),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct ThemeFontFace {
    pub family: String,
    pub src: String,
    pub weight: Option<String>,
    pub style: Option<String>,
}

impl ThemeFontFace {
    fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("family".into(), Value::String(self.family.clone()));
        obj.insert("src".into(), Value::String(self.src.clone()));
        if let Some(w) = &self.weight {
            obj.insert("weight".into(), Value::String(w.clone()));
        }
        if let Some(s) = &self.style {
            obj.insert("style".into(), Value::String(s.clone()));
        }
        Value::Object(obj)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct ThemeFonts {
    pub ui: Option<String>,
    pub prose: Option<String>,
    pub code: Option<String>,
    pub heading: Option<String>,
    pub faces: Vec<ThemeFontFace>,
}

impl ThemeFonts {
    pub(super) fn is_empty(&self) -> bool {
        self.ui.is_none()
            && self.prose.is_none()
            && self.code.is_none()
            && self.heading.is_none()
            && self.faces.is_empty()
    }

    pub(super) fn to_json(&self) -> Value {
        let mut obj = Map::new();
        if let Some(v) = &self.ui {
            obj.insert("ui".into(), Value::String(v.clone()));
        }
        if let Some(v) = &self.prose {
            obj.insert("prose".into(), Value::String(v.clone()));
        }
        if let Some(v) = &self.code {
            obj.insert("code".into(), Value::String(v.clone()));
        }
        if let Some(v) = &self.heading {
            obj.insert("heading".into(), Value::String(v.clone()));
        }
        if !self.faces.is_empty() {
            obj.insert(
                "faces".into(),
                Value::Array(self.faces.iter().map(ThemeFontFace::to_json).collect()),
            );
        }
        Value::Object(obj)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ThemeBackground {
    pub src: String,
    pub fit: Option<String>,
    pub position: Option<String>,
    pub overlay: Option<String>,
    pub overlay_opacity: Option<f64>,
    pub blur: Option<f64>,
    pub opacity: Option<f64>,
}

pub(super) type ThemeBackgrounds = BTreeMap<ThemeBackgroundRegion, ThemeBackground>;

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct ThemeBackgroundPatch {
    pub src: Option<String>,
    pub fit: Option<String>,
    pub position: Option<String>,
    /// `None` = unchanged, `Some(None)` = explicitly cleared (`null`), `Some(Some(c))` = set.
    pub overlay: Option<Option<String>>,
    pub overlay_opacity: Option<f64>,
    pub blur: Option<f64>,
    pub opacity: Option<f64>,
}

impl ThemeBackgroundPatch {
    fn is_empty(&self) -> bool {
        self.src.is_none()
            && self.fit.is_none()
            && self.position.is_none()
            && self.overlay.is_none()
            && self.overlay_opacity.is_none()
            && self.blur.is_none()
            && self.opacity.is_none()
    }

    fn to_json(&self) -> Value {
        let mut obj = Map::new();
        if let Some(v) = &self.src {
            obj.insert("src".into(), Value::String(v.clone()));
        }
        if let Some(v) = &self.fit {
            obj.insert("fit".into(), Value::String(v.clone()));
        }
        if let Some(v) = &self.position {
            obj.insert("position".into(), Value::String(v.clone()));
        }
        if let Some(ov) = &self.overlay {
            obj.insert(
                "overlay".into(),
                match ov {
                    Some(s) => Value::String(s.clone()),
                    None => Value::Null,
                },
            );
        }
        if let Some(v) = self.overlay_opacity {
            obj.insert("overlayOpacity".into(), json!(v));
        }
        if let Some(v) = self.blur {
            obj.insert("blur".into(), json!(v));
        }
        if let Some(v) = self.opacity {
            obj.insert("opacity".into(), json!(v));
        }
        Value::Object(obj)
    }
}

pub(super) type ThemeBackgroundsTweak =
    BTreeMap<ThemeBackgroundRegion, Option<ThemeBackgroundPatch>>;

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct ThemeWindowStyle {
    pub material: Option<String>,
    pub opacity: Option<f64>,
}

impl ThemeWindowStyle {
    fn is_empty(&self) -> bool {
        self.material.is_none() && self.opacity.is_none()
    }

    fn to_json(&self) -> Value {
        let mut obj = Map::new();
        if let Some(m) = &self.material {
            obj.insert("material".into(), Value::String(m.clone()));
        }
        if let Some(o) = self.opacity {
            obj.insert("opacity".into(), json!(o));
        }
        Value::Object(obj)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct ThemeIcons {
    pub app: Option<String>,
    pub tray: Option<String>,
    pub ui: BTreeMap<String, String>,
    pub files: BTreeMap<String, String>,
    pub folders: BTreeMap<String, String>,
}

impl ThemeIcons {
    pub(super) fn is_empty(&self) -> bool {
        self.app.is_none()
            && self.tray.is_none()
            && self.ui.is_empty()
            && self.files.is_empty()
            && self.folders.is_empty()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct ThemeIconsTweak {
    pub app: Option<Option<String>>,
    pub tray: Option<Option<String>>,
    pub ui: BTreeMap<String, Option<String>>,
    pub files: BTreeMap<String, Option<String>>,
    pub folders: BTreeMap<String, Option<String>>,
}

impl ThemeIconsTweak {
    fn is_empty(&self) -> bool {
        self.app.is_none()
            && self.tray.is_none()
            && self.ui.is_empty()
            && self.files.is_empty()
            && self.folders.is_empty()
    }

    fn to_json(&self) -> Value {
        let mut obj = Map::new();
        if let Some(app) = &self.app {
            obj.insert(
                "app".into(),
                app.as_ref()
                    .map_or(Value::Null, |s| Value::String(s.clone())),
            );
        }
        if let Some(tray) = &self.tray {
            obj.insert(
                "tray".into(),
                tray.as_ref()
                    .map_or(Value::Null, |s| Value::String(s.clone())),
            );
        }
        for (name, map) in [
            ("ui", &self.ui),
            ("files", &self.files),
            ("folders", &self.folders),
        ] {
            if !map.is_empty() {
                let mut m = Map::new();
                for (k, v) in map {
                    m.insert(
                        k.clone(),
                        v.as_ref().map_or(Value::Null, |s| Value::String(s.clone())),
                    );
                }
                obj.insert(name.into(), Value::Object(m));
            }
        }
        Value::Object(obj)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum ThemeLocalizedText {
    Plain(String),
    Map(BTreeMap<String, String>),
}

impl ThemeLocalizedText {
    pub(super) fn resolve(&self, locale: &str) -> String {
        match self {
            ThemeLocalizedText::Plain(s) => s.clone(),
            ThemeLocalizedText::Map(map) => {
                if let Some(v) = map.get(locale)
                    && !v.is_empty()
                {
                    return v.clone();
                }
                let normalized = locale.replace('_', "-");
                if let Some(v) = map.get(&normalized)
                    && !v.is_empty()
                {
                    return v.clone();
                }
                if let Some(lang) = normalized.split('-').next().map(str::to_ascii_lowercase)
                    && !lang.is_empty()
                {
                    if let Some(v) = map.get(&lang)
                        && !v.is_empty()
                    {
                        return v.clone();
                    }
                    let prefix = format!("{lang}-");
                    for (k, v) in map {
                        if k.replace('_', "-")
                            .to_ascii_lowercase()
                            .starts_with(&prefix)
                            && !v.is_empty()
                        {
                            return v.clone();
                        }
                    }
                }
                if let Some(v) = map.get("en")
                    && !v.is_empty()
                {
                    return v.clone();
                }
                if let Some(v) = map.get("zh-CN")
                    && !v.is_empty()
                {
                    return v.clone();
                }
                map.values()
                    .find(|v| !v.is_empty())
                    .cloned()
                    .unwrap_or_default()
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum ThemeOptionValue {
    Text(String),
    Bool(bool),
    Number(f64),
}

impl ThemeOptionValue {
    pub(super) fn to_json(&self) -> Value {
        match self {
            ThemeOptionValue::Text(s) => Value::String(s.clone()),
            ThemeOptionValue::Bool(b) => Value::Bool(*b),
            ThemeOptionValue::Number(n) => json!(n),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct ThemeOptionVariantPatch {
    pub colors: BTreeMap<String, String>,
    pub tokens: BTreeMap<String, ValueToken>,
    pub code: Option<Option<String>>,
    pub backgrounds: ThemeBackgroundsTweak,
    pub window: Option<Option<ThemeWindowStyle>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct ThemeOptionPatch {
    pub fonts: Option<ThemeFonts>,
    pub tokens: BTreeMap<String, ValueToken>,
    pub backgrounds: ThemeBackgroundsTweak,
    pub window: Option<Option<ThemeWindowStyle>>,
    pub light: Option<ThemeOptionVariantPatch>,
    pub dark: Option<ThemeOptionVariantPatch>,
}

impl ThemeOptionPatch {
    fn is_empty(&self) -> bool {
        self.fonts.as_ref().is_none_or(ThemeFonts::is_empty)
            && self.tokens.is_empty()
            && self.backgrounds.is_empty()
            && self.window.is_none()
            && self.light.is_none()
            && self.dark.is_none()
    }

    fn to_tweak(&self) -> ThemeTweak {
        let to_var = |v: &ThemeOptionVariantPatch| ThemeVariantTweak {
            colors: v.colors.clone(),
            tokens: v.tokens.clone(),
            code: v.code.clone(),
            backgrounds: v.backgrounds.clone(),
            window: v.window.clone(),
            icons: None,
        };
        ThemeTweak {
            options: BTreeMap::new(),
            fonts: self.fonts.clone(),
            tokens: self.tokens.clone(),
            backgrounds: self.backgrounds.clone(),
            window: self.window.clone(),
            icons: None,
            sounds: BTreeMap::new(),
            light: self.light.as_ref().map(to_var),
            dark: self.dark.as_ref().map(to_var),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ThemeOptionChoice {
    pub value: String,
    pub label: ThemeLocalizedText,
    pub patch: Option<ThemeOptionPatch>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum ThemeOption {
    Choice {
        id: String,
        label: ThemeLocalizedText,
        description: Option<ThemeLocalizedText>,
        default: String,
        choices: Vec<ThemeOptionChoice>,
    },
    Toggle {
        id: String,
        label: ThemeLocalizedText,
        description: Option<ThemeLocalizedText>,
        default: bool,
        when_true: Option<ThemeOptionPatch>,
        when_false: Option<ThemeOptionPatch>,
    },
    Range {
        id: String,
        label: ThemeLocalizedText,
        description: Option<ThemeLocalizedText>,
        default: f64,
        min: f64,
        max: f64,
        step: Option<f64>,
        unit: Option<String>,
        target: String,
    },
}

impl ThemeOption {
    pub(super) fn id(&self) -> &str {
        match self {
            ThemeOption::Choice { id, .. }
            | ThemeOption::Toggle { id, .. }
            | ThemeOption::Range { id, .. } => id,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct ThemeVariant {
    pub colors: BTreeMap<String, String>,
    pub tokens: BTreeMap<String, ValueToken>,
    pub code: Option<String>,
    pub backgrounds: ThemeBackgrounds,
    pub window: Option<ThemeWindowStyle>,
    pub icons: Option<ThemeIcons>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Theme {
    pub format: u8,
    pub name: String,
    pub author: Option<String>,
    pub version: Option<String>,
    pub license: Option<String>,
    pub description: Option<String>,
    pub preview: Option<String>,
    pub previews_light: Option<String>,
    pub previews_dark: Option<String>,
    pub fonts: Option<ThemeFonts>,
    pub tokens: BTreeMap<String, ValueToken>,
    pub backgrounds: ThemeBackgrounds,
    pub window: Option<ThemeWindowStyle>,
    pub icons: Option<ThemeIcons>,
    pub sounds: BTreeMap<String, String>,
    pub options: Vec<ThemeOption>,
    pub min_kettu_version: Option<String>,
    pub light: Option<ThemeVariant>,
    pub dark: Option<ThemeVariant>,
}

impl Theme {
    pub(super) fn has_mode(&self, mode: ThemeMode) -> bool {
        match mode {
            ThemeMode::Light => self.light.is_some(),
            ThemeMode::Dark => self.dark.is_some(),
        }
    }

    pub(super) fn pinned_mode(&self) -> Option<ThemeMode> {
        match (self.light.is_some(), self.dark.is_some()) {
            (true, false) => Some(ThemeMode::Light),
            (false, true) => Some(ThemeMode::Dark),
            _ => None,
        }
    }

    pub(super) fn variant(&self, mode: ThemeMode) -> Option<&ThemeVariant> {
        match mode {
            ThemeMode::Light => self.light.as_ref().or(self.dark.as_ref()),
            ThemeMode::Dark => self.dark.as_ref().or(self.light.as_ref()),
        }
    }

    pub(super) fn resolve_backgrounds(&self, mode: ThemeMode) -> Option<ThemeBackgrounds> {
        let own = self.variant(mode).map(|v| &v.backgrounds);
        if self.backgrounds.is_empty() && own.is_none_or(BTreeMap::is_empty) {
            return None;
        }
        let mut merged = self.backgrounds.clone();
        if let Some(own) = own {
            for (&k, v) in own {
                merged.insert(k, v.clone());
            }
        }
        Some(merged)
    }

    pub(super) fn resolve_window(&self, mode: ThemeMode) -> Option<ThemeWindowStyle> {
        let own = self.variant(mode).and_then(|v| v.window.as_ref());
        if self.window.is_none() && own.is_none() {
            return None;
        }
        let mut out = self.window.clone().unwrap_or_default();
        if let Some(own) = own {
            if let Some(m) = &own.material {
                out.material = Some(m.clone());
            }
            if let Some(o) = own.opacity {
                out.opacity = Some(o);
            }
        }
        Some(out)
    }

    pub(super) fn resolve_icons(&self, mode: ThemeMode) -> Option<ThemeIcons> {
        let own = self.variant(mode).and_then(|v| v.icons.as_ref());
        if self.icons.is_none() && own.is_none() {
            return None;
        }
        let shared = self.icons.as_ref();
        let mut out = ThemeIcons {
            app: own
                .and_then(|i| i.app.clone())
                .or_else(|| shared.and_then(|i| i.app.clone())),
            tray: own
                .and_then(|i| i.tray.clone())
                .or_else(|| shared.and_then(|i| i.tray.clone())),
            ui: shared.map(|i| i.ui.clone()).unwrap_or_default(),
            files: shared.map(|i| i.files.clone()).unwrap_or_default(),
            folders: shared.map(|i| i.folders.clone()).unwrap_or_default(),
        };
        if let Some(own) = own {
            for (k, v) in &own.ui {
                out.ui.insert(k.clone(), v.clone());
            }
            for (k, v) in &own.files {
                out.files.insert(k.clone(), v.clone());
            }
            for (k, v) in &own.folders {
                out.folders.insert(k.clone(), v.clone());
            }
        }
        (!out.is_empty()).then_some(out)
    }

    pub(super) fn preview_asset(&self, mode: ThemeMode) -> Option<&str> {
        let mode_preview = match mode {
            ThemeMode::Light => self.previews_light.as_deref(),
            ThemeMode::Dark => self.previews_dark.as_deref(),
        };
        if let Some(p) = mode_preview {
            return Some(p);
        }
        if let Some(own) = self.pinned_mode() {
            let own_preview = match own {
                ThemeMode::Light => self.previews_light.as_deref(),
                ThemeMode::Dark => self.previews_dark.as_deref(),
            };
            if let Some(p) = own_preview {
                return Some(p);
            }
        }
        self.preview.as_deref()
    }

    pub(super) fn has_mix_part(&self, part: &str) -> bool {
        match part {
            "backgrounds" => {
                !self.backgrounds.is_empty()
                    || self
                        .light
                        .as_ref()
                        .is_some_and(|v| !v.backgrounds.is_empty())
                    || self
                        .dark
                        .as_ref()
                        .is_some_and(|v| !v.backgrounds.is_empty())
            }
            "fileIcons" => {
                let has_files = |icons: Option<&ThemeIcons>| {
                    icons.is_some_and(|i| !i.files.is_empty() || !i.folders.is_empty())
                };
                has_files(self.icons.as_ref())
                    || has_files(self.light.as_ref().and_then(|v| v.icons.as_ref()))
                    || has_files(self.dark.as_ref().and_then(|v| v.icons.as_ref()))
            }
            "sounds" => !self.sounds.is_empty(),
            "code" => {
                let has_syntax = |v: Option<&ThemeVariant>| {
                    v.is_some_and(|v| {
                        v.code.is_some() || v.colors.keys().any(|k| k.starts_with("syntax-"))
                    })
                };
                has_syntax(self.light.as_ref()) || has_syntax(self.dark.as_ref())
            }
            _ => false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct ThemeVariantTweak {
    pub colors: BTreeMap<String, String>,
    pub tokens: BTreeMap<String, ValueToken>,
    pub code: Option<Option<String>>,
    pub backgrounds: ThemeBackgroundsTweak,
    pub window: Option<Option<ThemeWindowStyle>>,
    pub icons: Option<ThemeIconsTweak>,
}

impl ThemeVariantTweak {
    fn prune(self) -> Option<Self> {
        let mut backgrounds = ThemeBackgroundsTweak::new();
        for (region, patch_opt) in self.backgrounds {
            match patch_opt {
                None => {
                    backgrounds.insert(region, None);
                }
                Some(patch) if !patch.is_empty() => {
                    backgrounds.insert(region, Some(patch));
                }
                Some(_) => {}
            }
        }
        let window = match self.window {
            None => None,
            Some(None) => Some(None),
            Some(Some(w)) if !w.is_empty() => Some(Some(w)),
            Some(Some(_)) => None,
        };
        let icons = self.icons.filter(|i| !i.is_empty());
        let out = ThemeVariantTweak {
            colors: self.colors,
            tokens: self.tokens,
            code: self.code,
            backgrounds,
            window,
            icons,
        };
        if out.colors.is_empty()
            && out.tokens.is_empty()
            && out.code.is_none()
            && out.backgrounds.is_empty()
            && out.window.is_none()
            && out.icons.is_none()
        {
            None
        } else {
            Some(out)
        }
    }

    fn to_json(&self) -> Value {
        let mut obj = Map::new();
        if !self.colors.is_empty() {
            let mut m = Map::new();
            for (k, v) in &self.colors {
                m.insert(k.clone(), Value::String(v.clone()));
            }
            obj.insert("colors".into(), Value::Object(m));
        }
        if !self.tokens.is_empty() {
            let mut m = Map::new();
            for (k, v) in &self.tokens {
                m.insert(k.clone(), v.to_json());
            }
            obj.insert("tokens".into(), Value::Object(m));
        }
        if let Some(code) = &self.code {
            obj.insert(
                "code".into(),
                code.as_ref()
                    .map_or(Value::Null, |s| Value::String(s.clone())),
            );
        }
        if !self.backgrounds.is_empty() {
            let mut m = Map::new();
            for (&r, patch) in &self.backgrounds {
                m.insert(
                    r.as_str().into(),
                    patch
                        .as_ref()
                        .map_or(Value::Null, ThemeBackgroundPatch::to_json),
                );
            }
            obj.insert("backgrounds".into(), Value::Object(m));
        }
        if let Some(win) = &self.window {
            obj.insert(
                "window".into(),
                win.as_ref().map_or(Value::Null, ThemeWindowStyle::to_json),
            );
        }
        if let Some(icons) = &self.icons
            && !icons.is_empty()
        {
            obj.insert("icons".into(), icons.to_json());
        }
        Value::Object(obj)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct ThemeTweak {
    pub options: BTreeMap<String, ThemeOptionValue>,
    pub fonts: Option<ThemeFonts>,
    pub tokens: BTreeMap<String, ValueToken>,
    pub backgrounds: ThemeBackgroundsTweak,
    pub window: Option<Option<ThemeWindowStyle>>,
    pub icons: Option<ThemeIconsTweak>,
    pub sounds: BTreeMap<String, Option<String>>,
    pub light: Option<ThemeVariantTweak>,
    pub dark: Option<ThemeVariantTweak>,
}

impl ThemeTweak {
    pub(super) fn empty() -> Self {
        Self::default()
    }

    pub(super) fn variant_mut(&mut self, mode: ThemeMode) -> &mut ThemeVariantTweak {
        match mode {
            ThemeMode::Light => self.light.get_or_insert_with(ThemeVariantTweak::default),
            ThemeMode::Dark => self.dark.get_or_insert_with(ThemeVariantTweak::default),
        }
    }

    pub(super) fn variant(&self, mode: ThemeMode) -> Option<&ThemeVariantTweak> {
        match mode {
            ThemeMode::Light => self.light.as_ref(),
            ThemeMode::Dark => self.dark.as_ref(),
        }
    }

    pub(super) fn prune(self) -> Self {
        let fonts = self.fonts.filter(|f| !f.is_empty());
        let mut backgrounds = ThemeBackgroundsTweak::new();
        for (region, patch_opt) in self.backgrounds {
            match patch_opt {
                None => {
                    backgrounds.insert(region, None);
                }
                Some(patch) if !patch.is_empty() => {
                    backgrounds.insert(region, Some(patch));
                }
                Some(_) => {}
            }
        }
        let window = match self.window {
            None => None,
            Some(None) => Some(None),
            Some(Some(w)) if !w.is_empty() => Some(Some(w)),
            Some(Some(_)) => None,
        };
        let icons = self.icons.filter(|i| !i.is_empty());
        ThemeTweak {
            options: self.options,
            fonts,
            tokens: self.tokens,
            backgrounds,
            window,
            icons,
            sounds: self.sounds,
            light: self.light.and_then(ThemeVariantTweak::prune),
            dark: self.dark.and_then(ThemeVariantTweak::prune),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        let pruned = self.clone().prune();
        pruned.options.is_empty() && !pruned.has_non_option_tweaks()
    }

    pub(super) fn has_non_option_tweaks(&self) -> bool {
        let pruned = self.clone().prune();
        pruned.fonts.is_some()
            || !pruned.tokens.is_empty()
            || !pruned.backgrounds.is_empty()
            || pruned.window.is_some()
            || pruned.icons.is_some()
            || !pruned.sounds.is_empty()
            || pruned.light.is_some()
            || pruned.dark.is_some()
    }

    pub(super) fn to_json(&self) -> Value {
        let pruned = self.clone().prune();
        let mut obj = Map::new();
        obj.insert("version".into(), Value::from(THEME_TWEAK_VERSION));
        if !pruned.options.is_empty() {
            let mut m = Map::new();
            for (k, v) in &pruned.options {
                m.insert(k.clone(), v.to_json());
            }
            obj.insert("options".into(), Value::Object(m));
        }
        if let Some(fonts) = &pruned.fonts {
            obj.insert("fonts".into(), fonts.to_json());
        }
        if !pruned.tokens.is_empty() {
            let mut m = Map::new();
            for (k, v) in &pruned.tokens {
                m.insert(k.clone(), v.to_json());
            }
            obj.insert("tokens".into(), Value::Object(m));
        }
        if !pruned.backgrounds.is_empty() {
            let mut m = Map::new();
            for (&r, patch) in &pruned.backgrounds {
                m.insert(
                    r.as_str().into(),
                    patch
                        .as_ref()
                        .map_or(Value::Null, ThemeBackgroundPatch::to_json),
                );
            }
            obj.insert("backgrounds".into(), Value::Object(m));
        }
        if let Some(win) = &pruned.window {
            obj.insert(
                "window".into(),
                win.as_ref().map_or(Value::Null, ThemeWindowStyle::to_json),
            );
        }
        if let Some(icons) = &pruned.icons {
            obj.insert("icons".into(), icons.to_json());
        }
        if !pruned.sounds.is_empty() {
            let mut m = Map::new();
            for (k, v) in &pruned.sounds {
                m.insert(
                    k.clone(),
                    v.as_ref().map_or(Value::Null, |s| Value::String(s.clone())),
                );
            }
            obj.insert("sounds".into(), Value::Object(m));
        }
        if let Some(light) = &pruned.light {
            obj.insert("light".into(), light.to_json());
        }
        if let Some(dark) = &pruned.dark {
            obj.insert("dark".into(), dark.to_json());
        }
        Value::Object(obj)
    }
}

#[derive(Clone, Debug)]
pub(super) struct MarketplaceSource {
    pub listing_id: String,
    pub version: String,
    pub handle: Option<String>,
    pub official: bool,
}

impl MarketplaceSource {
    fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("listingId".into(), Value::String(self.listing_id.clone()));
        obj.insert("version".into(), Value::String(self.version.clone()));
        if let Some(h) = &self.handle {
            obj.insert("handle".into(), Value::String(h.clone()));
        }
        if self.official {
            obj.insert("official".into(), Value::Bool(true));
        }
        Value::Object(obj)
    }
}

#[derive(Clone, Debug)]
pub(super) struct GithubSource {
    pub url: String,
    pub repo: String,
    pub ref_name: Option<String>,
    pub subpath: Option<String>,
    pub commit: Option<String>,
}

impl GithubSource {
    fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("url".into(), Value::String(self.url.clone()));
        obj.insert("repo".into(), Value::String(self.repo.clone()));
        if let Some(r) = &self.ref_name {
            obj.insert("ref".into(), Value::String(r.clone()));
        }
        if let Some(s) = &self.subpath {
            obj.insert("subpath".into(), Value::String(s.clone()));
        }
        if let Some(c) = &self.commit {
            obj.insert("commit".into(), Value::String(c.clone()));
        }
        Value::Object(obj)
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct ThemeSources {
    pub catalog: BTreeMap<String, String>,
    pub marketplace: BTreeMap<String, MarketplaceSource>,
    pub github: BTreeMap<String, GithubSource>,
}

#[derive(Clone, Debug)]
pub(super) struct InstalledTheme {
    pub id: String,
    pub theme: Theme,
    pub is_package: bool,
    pub package_bytes: usize,
    pub package_files: usize,
    pub assets: BTreeMap<String, AssetKind>,
    pub marketplace: Option<MarketplaceSource>,
    pub github: Option<GithubSource>,
}

#[derive(Clone, Debug)]
pub(super) struct LoadedTweak {
    pub tweak: ThemeTweak,
    pub assets: BTreeMap<String, AssetKind>,
    pub asset_bytes: usize,
}

#[derive(Clone, Debug, Default)]
pub(super) struct LoadedThemeStore {
    pub installed: Vec<InstalledTheme>,
    pub tweaks: BTreeMap<String, LoadedTweak>,
    pub sources: ThemeSources,
}

impl LoadedThemeStore {
    pub(super) fn theme_by_id(&self, id: &str) -> Option<&InstalledTheme> {
        self.installed.iter().find(|item| item.id == id)
    }

    pub(super) fn installed_ids(&self) -> HashSet<&str> {
        self.installed.iter().map(|i| i.id.as_str()).collect()
    }

    pub(super) fn effective_theme(&self, id: &str, include_tweaks: bool) -> Option<Theme> {
        let base = if id == BUILTIN_THEME_ID {
            None
        } else {
            Some(&self.theme_by_id(id)?.theme)
        };
        let tweak = if include_tweaks {
            self.tweaks.get(id).map(|t| &t.tweak)
        } else {
            None
        };
        merge_theme_with_tweak(base, tweak)
    }

    pub(super) fn available_assets(&self, id: &str) -> BTreeMap<String, AssetKind> {
        let mut out = BTreeMap::new();
        if let Some(base) = self.theme_by_id(id) {
            for (k, &v) in &base.assets {
                out.insert(k.clone(), v);
            }
        }
        if let Some(tweak) = self.tweaks.get(id) {
            for (k, &v) in &tweak.assets {
                out.insert(k.clone(), v);
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Value token specs (matching `src/shared/theme-tokens.ts`)
// ---------------------------------------------------------------------------

enum ValueTokenSpec {
    Length(f64, f64),
    Number(f64, f64),
    Enum(&'static [&'static str]),
    Shadow,
}

const MOTION_EASINGS: &[&str] = &[
    "cubic-bezier(0.2, 0.8, 0.2, 1)",
    "cubic-bezier(0.22, 1, 0.36, 1)",
    "cubic-bezier(0.16, 1, 0.3, 1)",
    "cubic-bezier(0.165, 0.84, 0.44, 1)",
    "cubic-bezier(0.4, 0, 0.2, 1)",
    "ease",
    "ease-out",
    "ease-in-out",
    "linear",
];
const MOTION_NONE_VALS: &[&str] = &["off", "on"];
const LINK_UNDERLINE_VALS: &[&str] = &["always", "hover", "none"];
const SCROLLBAR_WIDTH_VALS: &[&str] = &["auto", "thin", "none"];
const CURSOR_STYLE_VALS: &[&str] = &["bar", "block", "underline"];

fn value_token_spec(name: &str) -> Option<ValueTokenSpec> {
    use ValueTokenSpec::*;
    Some(match name {
        "radius" => Length(0.0, 24.0),
        "radius-xs" => Length(0.0, 12.0),
        "radius-sm" => Length(0.0, 16.0),
        "radius-md" => Length(0.0, 18.0),
        "radius-lg" => Length(0.0, 24.0),
        "radius-tile" => Length(0.0, 24.0),
        "radius-xl" => Length(0.0, 28.0),
        "radius-2xl" => Length(0.0, 32.0),
        "radius-card" => Length(0.0, 32.0),
        "radius-modal" => Length(0.0, 32.0),
        "radius-dialog" => Length(0.0, 32.0),
        "radius-segments" => Length(0.0, 24.0),
        "radius-segment" => Length(0.0, 20.0),
        "radius-pill" => Length(0.0, 9999.0),
        "hairline" => Length(0.0, 3.0),
        "border-width" => Length(0.0, 4.0),
        "border-width-strong" => Length(0.0, 4.0),
        "border-width-focus" => Length(0.0, 4.0),
        "elevation-card"
        | "elevation-control"
        | "elevation-control-hover"
        | "elevation-raised"
        | "elevation-float"
        | "elevation-popover"
        | "elevation-dialog"
        | "elevation-toast"
        | "elevation-primary"
        | "elevation-thumb"
        | "elevation-sunk"
        | "elevation-sheet"
        | "elevation-tray-pop"
        | "elevation-attention"
        | "message-user-shadow"
        | "message-agent-shadow"
        | "code-block-shadow"
        | "composer-shadow"
        | "tab-active-shadow"
        | "button-shadow"
        | "switch-thumb-shadow"
        | "subagent-shadow" => Shadow,
        "blur-surface" | "blur-sidebar" | "blur-overlay" | "blur-subtle" | "blur-medium"
        | "blur-strong" => Length(0.0, 40.0),
        "type-scale-display" => Number(0.75, 1.5),
        "type-scale-heading" => Number(0.8, 1.4),
        "type-scale-small" => Number(0.8, 1.2),
        "type-scale-caption" => Number(0.8, 1.25),
        "type-ratio-h1" => Number(1.05, 2.2),
        "type-ratio-h2" => Number(1.0, 1.8),
        "type-ratio-h3" => Number(0.95, 1.5),
        "type-ratio-prose-muted" => Number(0.75, 1.0),
        "line-height-ui" => Number(1.15, 1.8),
        "line-height-prose" => Number(1.25, 2.1),
        "line-height-prose-user" => Number(1.2, 2.0),
        "line-height-code" => Number(1.2, 2.2),
        "line-height-heading" => Number(1.05, 1.7),
        "line-height-title" => Number(1.05, 1.6),
        "line-height-tight" => Number(1.0, 1.6),
        "letter-spacing-ui" => Number(-0.04, 0.08),
        "letter-spacing-prose" => Number(-0.04, 0.08),
        "letter-spacing-heading" => Number(-0.05, 0.08),
        "letter-spacing-title" => Number(-0.06, 0.08),
        "letter-spacing-code" => Number(-0.04, 0.1),
        "weight-normal" => Number(300.0, 500.0),
        "weight-medium" => Number(400.0, 650.0),
        "weight-semibold" => Number(500.0, 750.0),
        "weight-bold" => Number(600.0, 900.0),
        "spacing-scale" => Number(0.75, 1.5),
        "row-height" => Length(24.0, 48.0),
        "sidebar-row-height" => Length(24.0, 44.0),
        "control-height" => Length(22.0, 40.0),
        "control-height-sm" => Length(20.0, 36.0),
        "control-height-lg" => Length(28.0, 48.0),
        "button-height" => Length(24.0, 44.0),
        "card-header" => Length(28.0, 56.0),
        "top-bar" => Length(40.0, 68.0),
        "sheet-gap" => Length(0.0, 20.0),
        "composer-min" => Length(40.0, 120.0),
        "motion-scale" => Number(0.0, 3.0),
        "motion-easing" => Enum(MOTION_EASINGS),
        "motion-none" => Enum(MOTION_NONE_VALS),
        "message-user-radius" | "message-agent-radius" => Length(0.0, 32.0),
        "message-user-padding-x" | "message-agent-padding-x" => Length(0.0, 32.0),
        "message-user-padding-y" | "message-agent-padding-y" => Length(0.0, 24.0),
        "message-user-border-width" | "message-agent-border-width" => Length(0.0, 4.0),
        "link-weight" | "button-font-weight" => Number(300.0, 700.0),
        "link-underline" => Enum(LINK_UNDERLINE_VALS),
        "link-underline-width" => Length(0.0, 4.0),
        "link-underline-offset" => Length(0.0, 8.0),
        "link-icon-radius" => Length(0.0, 12.0),
        "code-block-radius" => Length(0.0, 24.0),
        "code-block-border-width" => Length(0.0, 4.0),
        "code-block-header-height" => Length(24.0, 48.0),
        "composer-radius" => Length(0.0, 32.0),
        "composer-border-width" => Length(0.0, 4.0),
        "sidebar-item-radius" => Length(0.0, 20.0),
        "tab-height" => Length(22.0, 44.0),
        "tab-radius" => Length(0.0, 20.0),
        "button-radius" => Length(0.0, 24.0),
        "button-radius-sm" => Length(0.0, 20.0),
        "switch-width" => Length(24.0, 48.0),
        "switch-height" => Length(14.0, 28.0),
        "switch-radius" | "switch-thumb-radius" => Length(0.0, 9999.0),
        "scrollbar-size" | "scrollbar-size-tight" => Length(4.0, 18.0),
        "scrollbar-inset" => Length(0.0, 6.0),
        "scrollbar-thumb-size" | "scrollbar-thumb-size-hover" => Length(2.0, 14.0),
        "scrollbar-radius" => Length(0.0, 9999.0),
        "scrollbar-width" => Enum(SCROLLBAR_WIDTH_VALS),
        "subagent-radius" => Length(0.0, 24.0),
        "status-dot-size" => Length(4.0, 14.0),
        "status-dot-radius" => Length(0.0, 9999.0),
        "status-dot-halo" => Length(0.0, 8.0),
        "terminal-cursor-style" => Enum(CURSOR_STYLE_VALS),
        _ => return None,
    })
}

pub(super) fn theme_option_range_bounds(target: &str) -> Option<(f64, f64)> {
    if target == "window.opacity" {
        return Some((0.2, 1.0));
    }
    if let Some(token) = target.strip_prefix("tokens.") {
        return match value_token_spec(token)? {
            ValueTokenSpec::Length(min, max) | ValueTokenSpec::Number(min, max) => Some((min, max)),
            _ => None,
        };
    }
    if let Some(rest) = target.strip_prefix("backgrounds.") {
        let mut parts = rest.split('.');
        let region = parts.next()?;
        let prop = parts.next()?;
        if parts.next().is_some() || ThemeBackgroundRegion::parse(region).is_none() {
            return None;
        }
        return match prop {
            "overlayOpacity" | "opacity" => Some((0.0, 1.0)),
            "blur" => Some((0.0, 64.0)),
            _ => None,
        };
    }
    None
}

// ---------------------------------------------------------------------------
// Path, extension, and asset magic-byte checks
// ---------------------------------------------------------------------------

fn is_windows_reserved(part: &str) -> bool {
    let base = part.split('.').next().unwrap_or(part).to_ascii_lowercase();
    matches!(
        base.as_str(),
        "con"
            | "prn"
            | "aux"
            | "nul"
            | "com1"
            | "com2"
            | "com3"
            | "com4"
            | "com5"
            | "com6"
            | "com7"
            | "com8"
            | "com9"
            | "lpt1"
            | "lpt2"
            | "lpt3"
            | "lpt4"
            | "lpt5"
            | "lpt6"
            | "lpt7"
            | "lpt8"
            | "lpt9"
    )
}

pub(super) fn safe_theme_package_path(file: &str) -> bool {
    if file.is_empty() || file.len() > 512 {
        return false;
    }
    if file
        .chars()
        .any(|c| matches!(c, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control())
    {
        return false;
    }
    file.split('/').all(|part| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && !part.ends_with('.')
            && !part.ends_with(' ')
            && !is_windows_reserved(part)
    })
}

fn has_url_scheme_prefix(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_alphabetic() {
        return false;
    }
    for &b in &bytes[1..] {
        if b == b':' {
            return true;
        }
        if !(b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-')) {
            return false;
        }
    }
    false
}

pub(super) fn normalize_package_asset_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || has_url_scheme_prefix(trimmed)
        || trimmed.starts_with("//")
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed.contains('\\')
    {
        return None;
    }
    let without_dot = trimmed.strip_prefix("./").unwrap_or(trimmed);
    if !without_dot.starts_with("assets/") || !safe_theme_package_path(without_dot) {
        return None;
    }
    Some(without_dot.to_owned())
}

pub(super) fn asset_ext(file_path: &str) -> String {
    let name = file_path.rsplit('/').next().unwrap_or(file_path);
    match name.rfind('.') {
        Some(dot) if dot > 0 => name[dot..].to_ascii_lowercase(),
        _ => String::new(),
    }
}

pub(super) fn classify_theme_asset(file_path: &str) -> Option<(AssetKind, String)> {
    let ext = asset_ext(file_path);
    let kind = match ext.as_str() {
        ".png" | ".jpg" | ".jpeg" | ".webp" | ".gif" | ".avif" => AssetKind::Image,
        ".svg" => AssetKind::Svg,
        ".mp4" | ".webm" => AssetKind::Video,
        ".woff2" | ".ttf" | ".otf" => AssetKind::Font,
        ".wav" | ".mp3" | ".ogg" | ".m4a" | ".flac" => AssetKind::Audio,
        ".json" => AssetKind::Code,
        _ => return None,
    };
    Some((kind, ext))
}

pub(super) fn theme_asset_mime_type(file_path: &str, allow_code: bool) -> Option<&'static str> {
    match asset_ext(file_path).as_str() {
        ".png" => Some("image/png"),
        ".jpg" | ".jpeg" => Some("image/jpeg"),
        ".webp" => Some("image/webp"),
        ".gif" => Some("image/gif"),
        ".avif" => Some("image/avif"),
        ".svg" => Some("image/svg+xml"),
        ".mp4" => Some("video/mp4"),
        ".webm" => Some("video/webm"),
        ".woff2" => Some("font/woff2"),
        ".ttf" => Some("font/ttf"),
        ".otf" => Some("font/otf"),
        ".wav" => Some("audio/wav"),
        ".mp3" => Some("audio/mpeg"),
        ".ogg" => Some("audio/ogg"),
        ".m4a" => Some("audio/mp4"),
        ".flac" => Some("audio/flac"),
        ".json" if allow_code => Some("application/json"),
        _ => None,
    }
}

fn has_avif_brand(data: &[u8]) -> bool {
    if data.len() < 12 || &data[4..8] != b"ftyp" {
        return false;
    }
    let box_size = u32::from_be_bytes([data[0], data[1], data[2], data[3]]) as usize;
    let end = data.len().min(box_size);
    if end < 12 {
        return false;
    }
    if &data[8..12] == b"avif" || &data[8..12] == b"avis" {
        return true;
    }
    let mut i = 16;
    while i + 4 <= end {
        if &data[i..i + 4] == b"avif" || &data[i..i + 4] == b"avis" {
            return true;
        }
        i += 4;
    }
    false
}

fn valid_code_theme_asset(data: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(data) else {
        return false;
    };
    let Ok(raw) = serde_json::from_str::<Value>(text) else {
        return false;
    };
    let Some(obj) = raw.as_object() else {
        return false;
    };
    if let Some(colors) = obj.get("colors") {
        let Some(cmap) = colors.as_object() else {
            return false;
        };
        for val in cmap.values() {
            if val.as_str().and_then(parse_color).is_none() {
                return false;
            }
        }
    }
    if let Some(rules) = obj.get("tokenColors").or_else(|| obj.get("settings")) {
        let Some(arr) = rules.as_array() else {
            return false;
        };
        for entry in arr {
            let Some(eobj) = entry.as_object() else {
                return false;
            };
            if let Some(settings) = eobj.get("settings") {
                let Some(sobj) = settings.as_object() else {
                    return false;
                };
                for key in ["foreground", "background"] {
                    if let Some(v) = sobj.get(key)
                        && v.as_str().and_then(parse_color).is_none()
                    {
                        return false;
                    }
                }
                if let Some(fs) = sobj.get("fontStyle") {
                    let Some(s) = fs.as_str() else {
                        return false;
                    };
                    if !s.trim().is_empty()
                        && s.split_whitespace().any(|p| {
                            !matches!(
                                p.to_ascii_lowercase().as_str(),
                                "" | "none" | "italic" | "bold" | "underline" | "strikethrough"
                            )
                        })
                    {
                        return false;
                    }
                }
            }
        }
    }
    true
}

/// Validates asset bytes for non-SVG assets. SVG assets are rejected with
/// `Err("unsupported_op")` during discovery.
pub(super) fn validate_non_svg_asset_bytes(
    file_path: &str,
    data: &[u8],
    allowed: Option<&[AssetKind]>,
) -> Option<AssetKind> {
    let (kind, ext) = classify_theme_asset(file_path)?;
    if kind == AssetKind::Svg {
        return None;
    }
    if let Some(allowed) = allowed
        && !allowed.contains(&kind)
    {
        return None;
    }
    if data.is_empty() || data.len() > kind.max_bytes() {
        return None;
    }
    let valid = match kind {
        AssetKind::Image => match ext.as_str() {
            ".png" => {
                data.len() >= 24 && data[..8] == [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]
            }
            ".jpg" | ".jpeg" => data.len() >= 4 && data[..3] == [0xff, 0xd8, 0xff],
            ".webp" => data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP",
            ".gif" => data.len() >= 6 && (&data[..6] == b"GIF87a" || &data[..6] == b"GIF89a"),
            ".avif" => has_avif_brand(data),
            _ => false,
        },
        AssetKind::Video => match ext.as_str() {
            ".mp4" => {
                data.len() >= 12
                    && &data[4..8] == b"ftyp"
                    && u32::from_be_bytes([data[0], data[1], data[2], data[3]]) >= 12
            }
            ".webm" => data.len() >= 4 && data[..4] == [0x1a, 0x45, 0xdf, 0xa3],
            _ => false,
        },
        AssetKind::Font => match ext.as_str() {
            ".woff2" => data.len() >= 48 && &data[..4] == b"wOF2",
            ".otf" => data.len() >= 12 && &data[..4] == b"OTTO",
            ".ttf" => {
                data.len() >= 12 && (data[..4] == [0x00, 0x01, 0x00, 0x00] || &data[..4] == b"true")
            }
            _ => false,
        },
        AssetKind::Audio => match ext.as_str() {
            ".wav" => data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WAVE",
            ".mp3" => {
                data.len() >= 4
                    && (&data[..3] == b"ID3" || (data[0] == 0xff && (data[1] & 0xe0) == 0xe0))
            }
            ".ogg" => data.len() >= 4 && &data[..4] == b"OggS",
            ".m4a" => data.len() >= 12 && &data[4..8] == b"ftyp",
            ".flac" => data.len() >= 4 && &data[..4] == b"fLaC",
            _ => false,
        },
        AssetKind::Code => valid_code_theme_asset(data),
        AssetKind::Svg => false,
    };
    valid.then_some(kind)
}

// ---------------------------------------------------------------------------
// Text / field validators
// ---------------------------------------------------------------------------

fn plain_text(value: &Value, max: usize) -> Option<String> {
    let s = value.as_str()?.trim();
    if s.is_empty()
        || s.chars().count() > max
        || s.chars().any(|c| (c as u32) < 0x20 || c as u32 == 0x7f)
    {
        return None;
    }
    Some(s.to_owned())
}

fn is_semver_like(s: &str) -> bool {
    let mut parts = s.splitn(2, ['-', '+']);
    let core = parts.next().unwrap_or("");
    let nums: Vec<&str> = core.split('.').collect();
    if nums.len() != 3
        || nums
            .iter()
            .any(|n| n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()))
    {
        return false;
    }
    if let Some(rest) = parts.next() {
        !rest.is_empty()
            && rest
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
    } else {
        true
    }
}

fn is_kettu_version(s: &str) -> bool {
    let nums: Vec<&str> = s.split('.').collect();
    nums.len() == 3
        && nums
            .iter()
            .all(|n| !n.is_empty() && n.len() <= 4 && n.bytes().all(|b| b.is_ascii_digit()))
}

pub(super) fn theme_slug(name: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = true;
    for ch in name.nfkd() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            out.push(lower);
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    let capped = if trimmed.len() > MAX_SLUG {
        &trimmed[..MAX_SLUG]
    } else {
        trimmed
    };
    capped.trim_end_matches('-').to_owned()
}

fn is_code_theme_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn is_font_family_name(s: &str) -> bool {
    let bytes = s.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b'_' | b'-'))
}

fn is_icon_key(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_option_id_or_val(s: &str) -> bool {
    let bytes = s.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 48
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_locale_key(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    if parts.is_empty() || parts.len() > 3 {
        return false;
    }
    let first = parts[0];
    if !(2..=3).contains(&first.len()) || !first.bytes().all(|b| b.is_ascii_alphabetic()) {
        return false;
    }
    parts[1..]
        .iter()
        .all(|p| (2..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric()))
}

fn parse_font_weight(value: &Value) -> Option<String> {
    if let Some(n) = value.as_f64() {
        return n
            .is_finite()
            .then(|| (n.clamp(1.0, 1000.0).round() as i64).to_string());
    }
    let s = value.as_str()?.trim();
    let parts: Vec<&str> = s.split_whitespace().collect();
    if parts.is_empty() || parts.len() > 2 {
        return None;
    }
    let mut nums = Vec::with_capacity(parts.len());
    for part in parts {
        if part.is_empty() || part.len() > 4 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let v: i64 = part.parse().ok()?;
        nums.push(v.clamp(1, 1000));
    }
    if nums.len() == 2 && nums[0] > nums[1] {
        Some(format!("{} {}", nums[1], nums[0]))
    } else if nums.len() == 2 {
        Some(format!("{} {}", nums[0], nums[1]))
    } else {
        Some(nums[0].to_string())
    }
}

fn parse_position(value: &Value) -> Option<String> {
    let raw = value.as_str()?;
    let normalized = raw
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    if matches!(
        normalized.as_str(),
        "center"
            | "top"
            | "bottom"
            | "left"
            | "right"
            | "top left"
            | "top right"
            | "bottom left"
            | "bottom right"
            | "left top"
            | "right top"
            | "left bottom"
            | "right bottom"
    ) {
        return Some(normalized);
    }
    let parts: Vec<&str> = normalized.split(' ').collect();
    if parts.len() != 2 {
        return None;
    }
    let x: f64 = parts[0].strip_suffix('%')?.parse().ok()?;
    let y: f64 = parts[1].strip_suffix('%')?.parse().ok()?;
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    Some(format!("{}% {}%", x.clamp(0.0, 100.0), y.clamp(0.0, 100.0)))
}

// ---------------------------------------------------------------------------
// Manifest & Tweak parsers
// ---------------------------------------------------------------------------

struct AssetRef {
    asset: String,
    kinds: &'static [AssetKind],
}

const IMAGE_KINDS: &[AssetKind] = &[AssetKind::Image, AssetKind::Svg];
const BG_ASSET_KINDS: &[AssetKind] = &[AssetKind::Image, AssetKind::Svg, AssetKind::Video];
const FONT_KINDS: &[AssetKind] = &[AssetKind::Font];
const AUDIO_KINDS: &[AssetKind] = &[AssetKind::Audio];
const CODE_KINDS: &[AssetKind] = &[AssetKind::Code];

fn parse_value_tokens_map(
    raw: &Value,
    strict_unknown: bool,
) -> Option<BTreeMap<String, ValueToken>> {
    let obj = raw.as_object()?;
    let mut out = BTreeMap::new();
    for (token, value) in obj {
        let Some(spec) = value_token_spec(token) else {
            if strict_unknown {
                return None;
            }
            continue;
        };
        let parsed = match spec {
            ValueTokenSpec::Length(min, max) => {
                ValueToken::Number(parse_length_px_value(value)?.clamp(min, max))
            }
            ValueTokenSpec::Number(min, max) => {
                let n = value.as_f64()?;
                if !n.is_finite() {
                    return None;
                }
                ValueToken::Number(n.clamp(min, max))
            }
            ValueTokenSpec::Enum(vals) => {
                let s = value.as_str()?;
                if !vals.contains(&s) {
                    return None;
                }
                ValueToken::Text(s.to_owned())
            }
            ValueTokenSpec::Shadow => ValueToken::Text(parse_theme_shadow(value)?),
        };
        out.insert(token.clone(), parsed);
    }
    Some(out)
}

fn parse_backgrounds_manifest(raw: &Value, refs: &mut Vec<AssetRef>) -> Option<ThemeBackgrounds> {
    let obj = raw.as_object()?;
    let mut out = BTreeMap::new();
    for (region_key, val) in obj {
        let Some(region) = ThemeBackgroundRegion::parse(region_key) else {
            continue;
        };
        let vobj = val.as_object()?;
        let src = normalize_package_asset_path(vobj.get("src")?.as_str()?)?;
        refs.push(AssetRef {
            asset: src.clone(),
            kinds: BG_ASSET_KINDS,
        });
        let mut bg = ThemeBackground {
            src,
            fit: None,
            position: None,
            overlay: None,
            overlay_opacity: None,
            blur: None,
            opacity: None,
        };
        if let Some(fit_v) = vobj.get("fit") {
            let fit = fit_v.as_str()?;
            if !THEME_BACKGROUND_FITS.contains(&fit) {
                return None;
            }
            bg.fit = Some(fit.to_owned());
        }
        if let Some(pos_v) = vobj.get("position") {
            bg.position = Some(parse_position(pos_v)?);
        }
        if let Some(ov_v) = vobj.get("overlay") {
            let ov = ov_v.as_str()?;
            if ov.len() > MAX_COLOR || parse_color(ov).is_none() {
                return None;
            }
            bg.overlay = Some(ov.trim().to_owned());
        }
        if let Some(oo_v) = vobj.get("overlayOpacity") {
            let n = oo_v.as_f64()?;
            if !n.is_finite() {
                return None;
            }
            bg.overlay_opacity = Some(n.clamp(0.0, 1.0));
        }
        if let Some(blur_v) = vobj.get("blur") {
            bg.blur = Some(parse_length_px_value(blur_v)?.clamp(0.0, 64.0));
        }
        if let Some(op_v) = vobj.get("opacity") {
            let n = op_v.as_f64()?;
            if !n.is_finite() {
                return None;
            }
            bg.opacity = Some(n.clamp(0.0, 1.0));
        }
        out.insert(region, bg);
    }
    Some(out)
}

fn parse_backgrounds_patch(
    raw: &Value,
    strict_unknown: bool,
    refs: &mut Vec<AssetRef>,
) -> Option<ThemeBackgroundsTweak> {
    let obj = raw.as_object()?;
    let mut out = BTreeMap::new();
    for (region_key, val) in obj {
        let Some(region) = ThemeBackgroundRegion::parse(region_key) else {
            if strict_unknown {
                return None;
            }
            continue;
        };
        if val.is_null() {
            out.insert(region, None);
            continue;
        }
        let vobj = val.as_object()?;
        if strict_unknown
            && vobj.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "src" | "fit" | "position" | "overlay" | "overlayOpacity" | "blur" | "opacity"
                )
            })
        {
            return None;
        }
        let mut patch = ThemeBackgroundPatch::default();
        if let Some(src_v) = vobj.get("src") {
            let src = normalize_package_asset_path(src_v.as_str()?)?;
            refs.push(AssetRef {
                asset: src.clone(),
                kinds: BG_ASSET_KINDS,
            });
            patch.src = Some(src);
        }
        if let Some(fit_v) = vobj.get("fit") {
            let fit = fit_v.as_str()?;
            if !THEME_BACKGROUND_FITS.contains(&fit) {
                return None;
            }
            patch.fit = Some(fit.to_owned());
        }
        if let Some(pos_v) = vobj.get("position") {
            patch.position = Some(parse_position(pos_v)?);
        }
        if let Some(ov_v) = vobj.get("overlay") {
            if ov_v.is_null() {
                patch.overlay = Some(None);
            } else {
                let ov = ov_v.as_str()?;
                if ov.len() > MAX_COLOR || parse_color(ov).is_none() {
                    return None;
                }
                patch.overlay = Some(Some(ov.trim().to_owned()));
            }
        }
        if let Some(oo_v) = vobj.get("overlayOpacity") {
            let n = oo_v.as_f64()?;
            if !n.is_finite() {
                return None;
            }
            patch.overlay_opacity = Some(n.clamp(0.0, 1.0));
        }
        if let Some(blur_v) = vobj.get("blur") {
            patch.blur = Some(parse_length_px_value(blur_v)?.clamp(0.0, 64.0));
        }
        if let Some(op_v) = vobj.get("opacity") {
            let n = op_v.as_f64()?;
            if !n.is_finite() {
                return None;
            }
            patch.opacity = Some(n.clamp(0.0, 1.0));
        }
        if !patch.is_empty() {
            out.insert(region, Some(patch));
        }
    }
    Some(out)
}

fn parse_window_style(raw: &Value, strict_unknown: bool) -> Option<ThemeWindowStyle> {
    let obj = raw.as_object()?;
    if strict_unknown
        && obj
            .keys()
            .any(|k| !matches!(k.as_str(), "material" | "opacity"))
    {
        return None;
    }
    let mut win = ThemeWindowStyle::default();
    if let Some(m_v) = obj.get("material") {
        let m = m_v.as_str()?;
        if !THEME_WINDOW_MATERIALS.contains(&m) {
            return None;
        }
        win.material = Some(m.to_owned());
    }
    if let Some(op_v) = obj.get("opacity") {
        let n = op_v.as_f64()?;
        if !n.is_finite() {
            return None;
        }
        win.opacity = Some(n.clamp(0.2, 1.0));
    }
    Some(win)
}

fn parse_icons_manifest(raw: &Value, refs: &mut Vec<AssetRef>) -> Option<ThemeIcons> {
    let obj = raw.as_object()?;
    let mut icons = ThemeIcons::default();
    for (slot, dest) in [("app", &mut icons.app), ("tray", &mut icons.tray)] {
        if let Some(v) = obj.get(slot) {
            let asset = normalize_package_asset_path(v.as_str()?)?;
            refs.push(AssetRef {
                asset: asset.clone(),
                kinds: IMAGE_KINDS,
            });
            *dest = Some(asset);
        }
    }
    for (group, dest) in [
        ("ui", &mut icons.ui),
        ("files", &mut icons.files),
        ("folders", &mut icons.folders),
    ] {
        if let Some(v) = obj.get(group) {
            let map = v.as_object()?;
            if map.len() > MAX_ICON_MAP {
                return None;
            }
            for (k, av) in map {
                if !is_icon_key(k) {
                    return None;
                }
                let asset = normalize_package_asset_path(av.as_str()?)?;
                refs.push(AssetRef {
                    asset: asset.clone(),
                    kinds: IMAGE_KINDS,
                });
                dest.insert(k.clone(), asset);
            }
        }
    }
    Some(icons)
}

fn parse_icons_tweak(raw: &Value, refs: &mut Vec<AssetRef>) -> Option<ThemeIconsTweak> {
    let obj = raw.as_object()?;
    if obj
        .keys()
        .any(|k| !matches!(k.as_str(), "app" | "tray" | "ui" | "files" | "folders"))
    {
        return None;
    }
    let mut icons = ThemeIconsTweak::default();
    for (slot, dest) in [("app", &mut icons.app), ("tray", &mut icons.tray)] {
        if let Some(v) = obj.get(slot) {
            if v.is_null() {
                *dest = Some(None);
            } else {
                let asset = normalize_package_asset_path(v.as_str()?)?;
                refs.push(AssetRef {
                    asset: asset.clone(),
                    kinds: IMAGE_KINDS,
                });
                *dest = Some(Some(asset));
            }
        }
    }
    for (group, dest) in [
        ("ui", &mut icons.ui),
        ("files", &mut icons.files),
        ("folders", &mut icons.folders),
    ] {
        if let Some(v) = obj.get(group) {
            let map = v.as_object()?;
            if map.len() > MAX_ICON_MAP {
                return None;
            }
            for (k, av) in map {
                if !is_icon_key(k) {
                    return None;
                }
                if av.is_null() {
                    dest.insert(k.clone(), None);
                } else {
                    let asset = normalize_package_asset_path(av.as_str()?)?;
                    refs.push(AssetRef {
                        asset: asset.clone(),
                        kinds: IMAGE_KINDS,
                    });
                    dest.insert(k.clone(), Some(asset));
                }
            }
        }
    }
    Some(icons)
}

fn parse_localized_text(raw: &Value, max_len: usize) -> Option<ThemeLocalizedText> {
    if raw.is_string() {
        return Some(ThemeLocalizedText::Plain(plain_text(raw, max_len)?));
    }
    let obj = raw.as_object()?;
    if obj.is_empty() || obj.len() > MAX_OPTION_LOCALES {
        return None;
    }
    let mut out = BTreeMap::new();
    for (locale, val) in obj {
        if !is_locale_key(locale) {
            return None;
        }
        out.insert(locale.clone(), plain_text(val, max_len)?);
    }
    Some(ThemeLocalizedText::Map(out))
}

fn parse_option_patch(
    raw: &Value,
    custom_families: &HashSet<String>,
    refs: &mut Vec<AssetRef>,
) -> Option<ThemeOptionPatch> {
    let obj = raw.as_object()?;
    let mut patch = ThemeOptionPatch::default();
    if let Some(raw_fonts) = obj.get("fonts") {
        let fobj = raw_fonts.as_object()?;
        let mut fonts = ThemeFonts::default();
        for (role, val) in fobj {
            let face = val.as_str()?;
            match role.as_str() {
                "heading" => {
                    if !BUNDLED_UI_FONTS.contains(&face) && !custom_families.contains(face) {
                        return None;
                    }
                    fonts.heading = Some(face.to_owned());
                }
                "ui" => {
                    if !BUNDLED_UI_FONTS.contains(&face) && !custom_families.contains(face) {
                        return None;
                    }
                    fonts.ui = Some(face.to_owned());
                }
                "prose" => {
                    if !BUNDLED_PROSE_FONTS.contains(&face) && !custom_families.contains(face) {
                        return None;
                    }
                    fonts.prose = Some(face.to_owned());
                }
                "code" => {
                    if !BUNDLED_CODE_FONTS.contains(&face) && !custom_families.contains(face) {
                        return None;
                    }
                    fonts.code = Some(face.to_owned());
                }
                _ => {}
            }
        }
        if !fonts.is_empty() {
            patch.fonts = Some(fonts);
        }
    }
    if let Some(raw_tokens) = obj.get("tokens") {
        patch.tokens = parse_value_tokens_map(raw_tokens, false)?;
    }
    if let Some(raw_bg) = obj.get("backgrounds") {
        patch.backgrounds = parse_backgrounds_patch(raw_bg, false, refs)?;
    }
    if let Some(raw_win) = obj.get("window") {
        if raw_win.is_null() {
            patch.window = Some(None);
        } else {
            let w = parse_window_style(raw_win, false)?;
            if !w.is_empty() {
                patch.window = Some(Some(w));
            }
        }
    }
    for mode in ThemeMode::ALL {
        let Some(raw_var) = obj.get(mode.as_str()) else {
            continue;
        };
        let vobj = raw_var.as_object()?;
        let mut variant = ThemeOptionVariantPatch::default();
        if let Some(raw_colors) = vobj.get("colors") {
            let cmap = raw_colors.as_object()?;
            for (token, val) in cmap {
                if !is_theme_token(token) {
                    continue;
                }
                let s = val.as_str()?;
                let ok_color = s.len() <= MAX_COLOR && parse_color(s).is_some();
                let ok_grad =
                    is_theme_background_token(token) && parse_gradient_fallback(s).is_some();
                if !ok_color && !ok_grad {
                    return None;
                }
                variant.colors.insert(token.clone(), s.trim().to_owned());
            }
        }
        if let Some(code_v) = vobj.get("code") {
            if code_v.is_null() {
                variant.code = Some(None);
            } else {
                let code = code_v.as_str()?;
                if is_code_theme_id(code) {
                    variant.code = Some(Some(code.to_owned()));
                } else if code.starts_with("assets/") || code.starts_with("./assets/") {
                    let asset = normalize_package_asset_path(code)?;
                    if !asset.to_ascii_lowercase().ends_with(".json") {
                        return None;
                    }
                    refs.push(AssetRef {
                        asset: asset.clone(),
                        kinds: CODE_KINDS,
                    });
                    variant.code = Some(Some(asset));
                } else {
                    return None;
                }
            }
        }
        if let Some(raw_tokens) = vobj.get("tokens") {
            variant.tokens = parse_value_tokens_map(raw_tokens, false)?;
        }
        if let Some(raw_bg) = vobj.get("backgrounds") {
            variant.backgrounds = parse_backgrounds_patch(raw_bg, false, refs)?;
        }
        if let Some(raw_win) = vobj.get("window") {
            if raw_win.is_null() {
                variant.window = Some(None);
            } else {
                let w = parse_window_style(raw_win, false)?;
                if !w.is_empty() {
                    variant.window = Some(Some(w));
                }
            }
        }
        let empty = variant.colors.is_empty()
            && variant.tokens.is_empty()
            && variant.code.is_none()
            && variant.backgrounds.is_empty()
            && variant.window.is_none();
        if !empty {
            match mode {
                ThemeMode::Light => patch.light = Some(variant),
                ThemeMode::Dark => patch.dark = Some(variant),
            }
        }
    }
    Some(patch)
}

/// Only standalone color themes can be exchanged without an asset manifest.
pub(crate) fn sync_theme_manifest(raw: &Value) -> Option<Value> {
    let (theme, refs) = parse_theme_manifest(&serde_json::to_string(raw).ok()?)?;
    if !refs.is_empty()
        || raw.as_object()?.keys().any(|k| {
            !matches!(
                k.as_str(),
                "kettuTheme" | "name" | "author" | "version" | "light" | "dark"
            )
        })
    {
        return None;
    }
    let mut out = json!({"format":theme.format,"name":theme.name});
    if let Some(author) = theme.author {
        out["author"] = json!(author);
    }
    if let Some(version) = theme.version {
        out["version"] = json!(version);
    }
    for (mode, variant) in [("light", theme.light), ("dark", theme.dark)] {
        if let Some(v) = variant {
            if raw[mode]
                .as_object()?
                .keys()
                .any(|k| !matches!(k.as_str(), "colors" | "code"))
                || raw[mode]
                    .get("colors")
                    .is_some_and(|c| c.as_object().is_none_or(|o| o.len() != v.colors.len()))
            {
                return None;
            }
            out[mode] = json!({"colors":v.colors});
            if let Some(code) = v.code {
                out[mode]["code"] = json!(code);
            }
        }
    }
    Some(out)
}

fn parse_theme_manifest(source: &str) -> Option<(Theme, Vec<AssetRef>)> {
    if source.len() > THEME_MAX_BYTES {
        return None;
    }
    let raw: Value = serde_json::from_str(source).ok()?;
    let obj = raw.as_object()?;
    let format = obj.get("kettuTheme")?.as_u64()?;
    if format < 1 || format > THEME_FORMAT as u64 {
        return None;
    }
    let is_v2 = format >= 2;
    let name = plain_text(obj.get("name")?, MAX_NAME)?;
    if theme_slug(&name) == BUILTIN_THEME_ID {
        return None;
    }

    let mut refs = Vec::new();
    let author = match obj.get("author") {
        Some(v) => Some(plain_text(v, MAX_AUTHOR)?),
        None => None,
    };
    let version = match obj.get("version") {
        Some(v) => {
            let s = plain_text(v, MAX_VERSION)?;
            if !is_semver_like(&s) {
                return None;
            }
            Some(s)
        }
        None => None,
    };

    let mut license = None;
    let mut description = None;
    let mut preview = None;
    let mut previews_light = None;
    let mut previews_dark = None;
    if is_v2 {
        if let Some(v) = obj.get("license") {
            license = Some(plain_text(v, MAX_LICENSE)?);
        }
        if let Some(v) = obj.get("description") {
            description = Some(plain_text(v, MAX_DESCRIPTION)?);
        }
        if let Some(v) = obj.get("preview") {
            let asset = normalize_package_asset_path(v.as_str()?)?;
            refs.push(AssetRef {
                asset: asset.clone(),
                kinds: IMAGE_KINDS,
            });
            preview = Some(asset);
        }
        if let Some(v) = obj.get("previews") {
            let pobj = v.as_object()?;
            for (k, pv) in pobj {
                match k.as_str() {
                    "light" => {
                        let asset = normalize_package_asset_path(pv.as_str()?)?;
                        refs.push(AssetRef {
                            asset: asset.clone(),
                            kinds: IMAGE_KINDS,
                        });
                        previews_light = Some(asset);
                    }
                    "dark" => {
                        let asset = normalize_package_asset_path(pv.as_str()?)?;
                        refs.push(AssetRef {
                            asset: asset.clone(),
                            kinds: IMAGE_KINDS,
                        });
                        previews_dark = Some(asset);
                    }
                    _ => {}
                }
            }
        }
    }

    let mut light = None;
    let mut dark = None;
    for mode in ThemeMode::ALL {
        let Some(raw_var) = obj.get(mode.as_str()) else {
            if !is_v2 {
                return None;
            }
            continue;
        };
        let vobj = raw_var.as_object()?;
        let mut variant = ThemeVariant::default();
        if let Some(raw_colors) = vobj.get("colors") {
            let cmap = raw_colors.as_object()?;
            for (token, val) in cmap {
                if !is_theme_token(token) {
                    continue;
                }
                let s = val.as_str()?;
                let ok_color = s.len() <= MAX_COLOR && parse_color(s).is_some();
                let ok_grad = is_v2
                    && is_theme_background_token(token)
                    && parse_gradient_fallback(s).is_some();
                if !ok_color && !ok_grad {
                    return None;
                }
                variant.colors.insert(token.clone(), s.trim().to_owned());
            }
        }
        if let Some(code_v) = vobj.get("code") {
            let code = code_v.as_str()?;
            if is_code_theme_id(code) {
                variant.code = Some(code.to_owned());
            } else if is_v2 && (code.starts_with("assets/") || code.starts_with("./assets/")) {
                let asset = normalize_package_asset_path(code)?;
                if !asset.to_ascii_lowercase().ends_with(".json") {
                    return None;
                }
                refs.push(AssetRef {
                    asset: asset.clone(),
                    kinds: CODE_KINDS,
                });
                variant.code = Some(asset);
            } else {
                return None;
            }
        }
        if is_v2 {
            if let Some(rt) = vobj.get("tokens") {
                variant.tokens = parse_value_tokens_map(rt, false)?;
            }
            if let Some(rb) = vobj.get("backgrounds") {
                variant.backgrounds = parse_backgrounds_manifest(rb, &mut refs)?;
            }
            if let Some(rw) = vobj.get("window") {
                let w = parse_window_style(rw, false)?;
                if !w.is_empty() {
                    variant.window = Some(w);
                }
            }
            if let Some(ri) = vobj.get("icons") {
                let ic = parse_icons_manifest(ri, &mut refs)?;
                if !ic.is_empty() {
                    variant.icons = Some(ic);
                }
            }
        }
        match mode {
            ThemeMode::Light => light = Some(variant),
            ThemeMode::Dark => dark = Some(variant),
        }
    }

    let mut custom_families = HashSet::new();
    let mut fonts = None;
    if let Some(raw_fonts) = obj.get("fonts") {
        let fobj = raw_fonts.as_object()?;
        let mut chosen = ThemeFonts::default();
        if is_v2 && let Some(raw_faces) = fobj.get("faces") {
            let arr = raw_faces.as_array()?;
            if arr.len() > MAX_FONT_FACES {
                return None;
            }
            for entry in arr {
                let eobj = entry.as_object()?;
                let family = plain_text(eobj.get("family")?, MAX_NAME)?;
                if !is_font_family_name(&family) {
                    return None;
                }
                let src = normalize_package_asset_path(eobj.get("src")?.as_str()?)?;
                refs.push(AssetRef {
                    asset: src.clone(),
                    kinds: FONT_KINDS,
                });
                let weight = match eobj.get("weight") {
                    Some(v) => Some(parse_font_weight(v)?),
                    None => None,
                };
                let style = match eobj.get("style") {
                    Some(v) => {
                        let s = v.as_str()?;
                        if !matches!(s, "normal" | "italic" | "oblique") {
                            return None;
                        }
                        Some(s.to_owned())
                    }
                    None => None,
                };
                custom_families.insert(family.clone());
                chosen.faces.push(ThemeFontFace {
                    family,
                    src,
                    weight,
                    style,
                });
            }
        }
        for (role, val) in fobj {
            if is_v2 && role == "faces" {
                continue;
            }
            let Some(face) = val.as_str() else {
                return None;
            };
            match role.as_str() {
                "heading" if is_v2 => {
                    if !BUNDLED_UI_FONTS.contains(&face) && !custom_families.contains(face) {
                        return None;
                    }
                    chosen.heading = Some(face.to_owned());
                }
                "ui" => {
                    if !BUNDLED_UI_FONTS.contains(&face)
                        && !(is_v2 && custom_families.contains(face))
                    {
                        return None;
                    }
                    chosen.ui = Some(face.to_owned());
                }
                "prose" => {
                    if !BUNDLED_PROSE_FONTS.contains(&face)
                        && !(is_v2 && custom_families.contains(face))
                    {
                        return None;
                    }
                    chosen.prose = Some(face.to_owned());
                }
                "code" => {
                    if !BUNDLED_CODE_FONTS.contains(&face)
                        && !(is_v2 && custom_families.contains(face))
                    {
                        return None;
                    }
                    chosen.code = Some(face.to_owned());
                }
                _ => {}
            }
        }
        if !chosen.is_empty() {
            fonts = Some(chosen);
        }
    }

    let mut tokens = BTreeMap::new();
    let mut backgrounds = BTreeMap::new();
    let mut window = None;
    let mut icons = None;
    let mut sounds = BTreeMap::new();
    let mut options = Vec::new();
    let mut min_kettu_version = None;
    if is_v2 {
        if let Some(rt) = obj.get("tokens") {
            tokens = parse_value_tokens_map(rt, false)?;
        }
        if let Some(rb) = obj.get("backgrounds") {
            backgrounds = parse_backgrounds_manifest(rb, &mut refs)?;
        }
        if let Some(rw) = obj.get("window") {
            let w = parse_window_style(rw, false)?;
            if !w.is_empty() {
                window = Some(w);
            }
        }
        if let Some(ri) = obj.get("icons") {
            let ic = parse_icons_manifest(ri, &mut refs)?;
            if !ic.is_empty() {
                icons = Some(ic);
            }
        }
        if let Some(rs) = obj.get("sounds") {
            let smap = rs.as_object()?;
            for (scenario, val) in smap {
                if !NOTIFICATION_SOUND_SCENARIOS.contains(&scenario.as_str()) {
                    continue;
                }
                let asset = normalize_package_asset_path(val.as_str()?)?;
                refs.push(AssetRef {
                    asset: asset.clone(),
                    kinds: AUDIO_KINDS,
                });
                sounds.insert(scenario.clone(), asset);
            }
        }
        if let Some(ro) = obj.get("options") {
            let arr = ro.as_array()?;
            if arr.len() > MAX_OPTIONS {
                return None;
            }
            let mut seen_ids = HashSet::new();
            for entry in arr {
                let eobj = entry.as_object()?;
                let id = eobj.get("id")?.as_str()?;
                if !is_option_id_or_val(id) || !seen_ids.insert(id.to_owned()) {
                    return None;
                }
                let label = parse_localized_text(eobj.get("label")?, MAX_OPTION_LABEL)?;
                let description = match eobj.get("description") {
                    Some(v) => Some(parse_localized_text(v, MAX_OPTION_DESCRIPTION)?),
                    None => None,
                };
                match eobj.get("type")?.as_str()? {
                    "choice" => {
                        let raw_choices = eobj.get("choices")?.as_array()?;
                        if raw_choices.is_empty() || raw_choices.len() > MAX_OPTION_CHOICES {
                            return None;
                        }
                        let mut choices = Vec::with_capacity(raw_choices.len());
                        let mut seen_vals = HashSet::new();
                        for rc in raw_choices {
                            let cobj = rc.as_object()?;
                            let value = cobj.get("value")?.as_str()?;
                            if !is_option_id_or_val(value) || !seen_vals.insert(value.to_owned()) {
                                return None;
                            }
                            let clabel =
                                parse_localized_text(cobj.get("label")?, MAX_OPTION_LABEL)?;
                            if let Some(sw) = cobj.get("swatch") {
                                if let Some(s) = sw.as_str() {
                                    if s.len() > MAX_COLOR || parse_color(s).is_none() {
                                        return None;
                                    }
                                } else if let Some(so) = sw.as_object() {
                                    let l = so.get("light")?.as_str()?;
                                    let d = so.get("dark")?.as_str()?;
                                    if l.len() > MAX_COLOR
                                        || d.len() > MAX_COLOR
                                        || parse_color(l).is_none()
                                        || parse_color(d).is_none()
                                    {
                                        return None;
                                    }
                                } else {
                                    return None;
                                }
                            }
                            let patch = match cobj.get("patch") {
                                Some(pv) => {
                                    let p = parse_option_patch(pv, &custom_families, &mut refs)?;
                                    (!p.is_empty()).then_some(p)
                                }
                                None => None,
                            };
                            choices.push(ThemeOptionChoice {
                                value: value.to_owned(),
                                label: clabel,
                                patch,
                            });
                        }
                        let default_val = eobj.get("default")?.as_str()?;
                        if !seen_vals.contains(default_val) {
                            return None;
                        }
                        options.push(ThemeOption::Choice {
                            id: id.to_owned(),
                            label,
                            description,
                            default: default_val.to_owned(),
                            choices,
                        });
                    }
                    "toggle" => {
                        let default_val = eobj.get("default")?.as_bool()?;
                        let when_true = match eobj.get("whenTrue") {
                            Some(pv) => {
                                let p = parse_option_patch(pv, &custom_families, &mut refs)?;
                                (!p.is_empty()).then_some(p)
                            }
                            None => None,
                        };
                        let when_false = match eobj.get("whenFalse") {
                            Some(pv) => {
                                let p = parse_option_patch(pv, &custom_families, &mut refs)?;
                                (!p.is_empty()).then_some(p)
                            }
                            None => None,
                        };
                        options.push(ThemeOption::Toggle {
                            id: id.to_owned(),
                            label,
                            description,
                            default: default_val,
                            when_true,
                            when_false,
                        });
                    }
                    "range" => {
                        let target = eobj.get("target")?.as_str()?;
                        let (bmin, bmax) = theme_option_range_bounds(target)?;
                        let raw_min = eobj.get("min")?.as_f64()?;
                        let raw_max = eobj.get("max")?.as_f64()?;
                        let raw_def = eobj.get("default")?.as_f64()?;
                        if !raw_min.is_finite() || !raw_max.is_finite() || !raw_def.is_finite() {
                            return None;
                        }
                        let min = raw_min.clamp(bmin, bmax);
                        let max = raw_max.clamp(bmin, bmax);
                        if min >= max {
                            return None;
                        }
                        let step = match eobj.get("step") {
                            Some(sv) => {
                                let n = sv.as_f64()?;
                                if !n.is_finite() || n <= 0.0 {
                                    return None;
                                }
                                Some(n)
                            }
                            None => None,
                        };
                        let unit = match eobj.get("unit") {
                            Some(uv) => Some(plain_text(uv, MAX_OPTION_UNIT)?),
                            None => None,
                        };
                        options.push(ThemeOption::Range {
                            id: id.to_owned(),
                            label,
                            description,
                            default: raw_def.clamp(min, max),
                            min,
                            max,
                            step,
                            unit,
                            target: target.to_owned(),
                        });
                    }
                    _ => return None,
                }
            }
        }
        if let Some(mk) = obj.get("minKettuVersion").and_then(Value::as_str)
            && is_kettu_version(mk)
        {
            min_kettu_version = Some(mk.to_owned());
        }
    }

    Some((
        Theme {
            format: format as u8,
            name,
            author,
            version,
            license,
            description,
            preview,
            previews_light,
            previews_dark,
            fonts,
            tokens,
            backgrounds,
            window,
            icons,
            sounds,
            options,
            min_kettu_version,
            light,
            dark,
        },
        refs,
    ))
}

pub(super) fn parse_and_validate_tweak(
    raw: &Value,
    base_theme: Option<&Theme>,
    available_assets: &BTreeMap<String, AssetKind>,
) -> Option<ThemeTweak> {
    let obj = raw.as_object()?;
    if obj.get("version").and_then(Value::as_u64) != Some(THEME_TWEAK_VERSION as u64) {
        return None;
    }
    if obj.keys().any(|k| {
        !matches!(
            k.as_str(),
            "version"
                | "options"
                | "fonts"
                | "tokens"
                | "backgrounds"
                | "window"
                | "icons"
                | "sounds"
                | "light"
                | "dark"
        )
    }) {
        return None;
    }

    let mut refs = Vec::new();
    let mut tweak = ThemeTweak::empty();

    if let Some(raw_fonts) = obj.get("fonts") {
        let fobj = raw_fonts.as_object()?;
        let mut chosen = ThemeFonts::default();
        let mut custom_families: HashSet<String> = base_theme
            .and_then(|t| t.fonts.as_ref())
            .map(|f| f.faces.iter().map(|face| face.family.clone()).collect())
            .unwrap_or_default();
        if let Some(raw_faces) = fobj.get("faces") {
            let arr = raw_faces.as_array()?;
            if arr.len() > MAX_FONT_FACES {
                return None;
            }
            for entry in arr {
                let eobj = entry.as_object()?;
                if eobj
                    .keys()
                    .any(|k| !matches!(k.as_str(), "family" | "src" | "weight" | "style"))
                {
                    return None;
                }
                let family = plain_text(eobj.get("family")?, MAX_NAME)?;
                if !is_font_family_name(&family) {
                    return None;
                }
                let src = normalize_package_asset_path(eobj.get("src")?.as_str()?)?;
                refs.push(AssetRef {
                    asset: src.clone(),
                    kinds: FONT_KINDS,
                });
                let weight = match eobj.get("weight") {
                    Some(v) => Some(parse_font_weight(v)?),
                    None => None,
                };
                let style = match eobj.get("style") {
                    Some(v) => {
                        let s = v.as_str()?;
                        if !matches!(s, "normal" | "italic" | "oblique") {
                            return None;
                        }
                        Some(s.to_owned())
                    }
                    None => None,
                };
                custom_families.insert(family.clone());
                chosen.faces.push(ThemeFontFace {
                    family,
                    src,
                    weight,
                    style,
                });
            }
        }
        for (role, val) in fobj {
            if role == "faces" {
                continue;
            }
            let face = val.as_str()?;
            match role.as_str() {
                "heading" => {
                    if !BUNDLED_UI_FONTS.contains(&face) && !custom_families.contains(face) {
                        return None;
                    }
                    chosen.heading = Some(face.to_owned());
                }
                "ui" => {
                    if !BUNDLED_UI_FONTS.contains(&face) && !custom_families.contains(face) {
                        return None;
                    }
                    chosen.ui = Some(face.to_owned());
                }
                "prose" => {
                    if !BUNDLED_PROSE_FONTS.contains(&face) && !custom_families.contains(face) {
                        return None;
                    }
                    chosen.prose = Some(face.to_owned());
                }
                "code" => {
                    if !BUNDLED_CODE_FONTS.contains(&face) && !custom_families.contains(face) {
                        return None;
                    }
                    chosen.code = Some(face.to_owned());
                }
                _ => return None,
            }
        }
        if !chosen.is_empty() {
            tweak.fonts = Some(chosen);
        }
    }

    if let Some(rt) = obj.get("tokens") {
        tweak.tokens = parse_value_tokens_map(rt, true)?;
    }
    if let Some(rb) = obj.get("backgrounds") {
        tweak.backgrounds = parse_backgrounds_patch(rb, true, &mut refs)?;
    }
    if let Some(rw) = obj.get("window") {
        if rw.is_null() {
            tweak.window = Some(None);
        } else {
            let w = parse_window_style(rw, true)?;
            if !w.is_empty() {
                tweak.window = Some(Some(w));
            }
        }
    }
    if let Some(ri) = obj.get("icons") {
        let ic = parse_icons_tweak(ri, &mut refs)?;
        if !ic.is_empty() {
            tweak.icons = Some(ic);
        }
    }
    if let Some(rs) = obj.get("sounds") {
        let smap = rs.as_object()?;
        for (scenario, val) in smap {
            if !NOTIFICATION_SOUND_SCENARIOS.contains(&scenario.as_str()) {
                return None;
            }
            if val.is_null() {
                tweak.sounds.insert(scenario.clone(), None);
            } else {
                let asset = normalize_package_asset_path(val.as_str()?)?;
                refs.push(AssetRef {
                    asset: asset.clone(),
                    kinds: AUDIO_KINDS,
                });
                tweak.sounds.insert(scenario.clone(), Some(asset));
            }
        }
    }
    if let Some(ro) = obj.get("options") {
        let omap = ro.as_object()?;
        if omap.len() > MAX_TWEAK_OPTIONS {
            return None;
        }
        for (opt_id, val) in omap {
            if !is_option_id_or_val(opt_id) {
                return None;
            }
            let parsed = if let Some(b) = val.as_bool() {
                ThemeOptionValue::Bool(b)
            } else if let Some(n) = val.as_f64()
                && n.is_finite()
            {
                ThemeOptionValue::Number(n)
            } else if let Some(s) = val.as_str()
                && is_option_id_or_val(s)
            {
                ThemeOptionValue::Text(s.to_owned())
            } else {
                return None;
            };
            tweak.options.insert(opt_id.clone(), parsed);
        }
    }

    for mode in ThemeMode::ALL {
        let Some(raw_var) = obj.get(mode.as_str()) else {
            continue;
        };
        let vobj = raw_var.as_object()?;
        if vobj.keys().any(|k| {
            !matches!(
                k.as_str(),
                "colors" | "tokens" | "code" | "backgrounds" | "window" | "icons"
            )
        }) {
            return None;
        }
        let mut variant = ThemeVariantTweak::default();
        if let Some(rc) = vobj.get("colors") {
            let cmap = rc.as_object()?;
            for (token, val) in cmap {
                if !is_theme_token(token) {
                    return None;
                }
                let s = val.as_str()?;
                let ok_color = s.len() <= MAX_COLOR && parse_color(s).is_some();
                let ok_grad =
                    is_theme_background_token(token) && parse_gradient_fallback(s).is_some();
                if !ok_color && !ok_grad {
                    return None;
                }
                variant.colors.insert(token.clone(), s.trim().to_owned());
            }
        }
        if let Some(code_v) = vobj.get("code") {
            if code_v.is_null() {
                variant.code = Some(None);
            } else {
                let code = code_v.as_str()?;
                if is_code_theme_id(code) {
                    variant.code = Some(Some(code.to_owned()));
                } else if code.starts_with("assets/") || code.starts_with("./assets/") {
                    let asset = normalize_package_asset_path(code)?;
                    if !asset.to_ascii_lowercase().ends_with(".json") {
                        return None;
                    }
                    refs.push(AssetRef {
                        asset: asset.clone(),
                        kinds: CODE_KINDS,
                    });
                    variant.code = Some(Some(asset));
                } else {
                    return None;
                }
            }
        }
        if let Some(rt) = vobj.get("tokens") {
            variant.tokens = parse_value_tokens_map(rt, true)?;
        }
        if let Some(rb) = vobj.get("backgrounds") {
            variant.backgrounds = parse_backgrounds_patch(rb, true, &mut refs)?;
        }
        if let Some(rw) = vobj.get("window") {
            if rw.is_null() {
                variant.window = Some(None);
            } else {
                let w = parse_window_style(rw, true)?;
                if !w.is_empty() {
                    variant.window = Some(Some(w));
                }
            }
        }
        if let Some(ri) = vobj.get("icons") {
            let ic = parse_icons_tweak(ri, &mut refs)?;
            if !ic.is_empty() {
                variant.icons = Some(ic);
            }
        }
        if let Some(pruned) = variant.prune() {
            match mode {
                ThemeMode::Light => tweak.light = Some(pruned),
                ThemeMode::Dark => tweak.dark = Some(pruned),
            }
        }
    }

    for r in refs {
        let Some(&found_kind) = available_assets.get(&r.asset) else {
            return None;
        };
        if !r.kinds.contains(&found_kind) {
            return None;
        }
    }

    Some(tweak.prune())
}

// ---------------------------------------------------------------------------
// Merging base theme + options + per-theme tweak (`src/shared/theme-tweaks.ts`)
// ---------------------------------------------------------------------------

fn merge_background_entry(
    base: Option<&ThemeBackground>,
    patch: Option<&Option<ThemeBackgroundPatch>>,
) -> Option<ThemeBackground> {
    let Some(patch_opt) = patch else {
        return base.cloned();
    };
    let patch = patch_opt.as_ref()?;
    let src = patch.src.clone().or_else(|| base.map(|b| b.src.clone()))?;
    let mut merged = base.cloned().unwrap_or(ThemeBackground {
        src: src.clone(),
        fit: None,
        position: None,
        overlay: None,
        overlay_opacity: None,
        blur: None,
        opacity: None,
    });
    merged.src = src;
    if let Some(v) = &patch.fit {
        merged.fit = Some(v.clone());
    }
    if let Some(v) = &patch.position {
        merged.position = Some(v.clone());
    }
    if let Some(ov) = &patch.overlay {
        merged.overlay = ov.clone();
    }
    if let Some(v) = patch.overlay_opacity {
        merged.overlay_opacity = Some(v);
    }
    if let Some(v) = patch.blur {
        merged.blur = Some(v);
    }
    if let Some(v) = patch.opacity {
        merged.opacity = Some(v);
    }
    Some(merged)
}

fn merge_backgrounds(base: &ThemeBackgrounds, patch: &ThemeBackgroundsTweak) -> ThemeBackgrounds {
    let mut out = BTreeMap::new();
    for region in ThemeBackgroundRegion::ALL {
        if let Some(merged) = merge_background_entry(base.get(&region), patch.get(&region)) {
            out.insert(region, merged);
        }
    }
    out
}

fn merge_window(
    base: Option<&ThemeWindowStyle>,
    patch: Option<&Option<ThemeWindowStyle>>,
) -> Option<ThemeWindowStyle> {
    match patch {
        None => base.cloned(),
        Some(None) => None,
        Some(Some(p)) => {
            let mut merged = base.cloned().unwrap_or_default();
            if let Some(m) = &p.material {
                merged.material = Some(m.clone());
            }
            if let Some(o) = p.opacity {
                merged.opacity = Some(o);
            }
            (!merged.is_empty()).then_some(merged)
        }
    }
}

fn merge_icon_map(
    base: Option<&BTreeMap<String, String>>,
    patch: &BTreeMap<String, Option<String>>,
) -> BTreeMap<String, String> {
    let mut out = base.cloned().unwrap_or_default();
    for (k, v) in patch {
        match v {
            None => {
                out.remove(k);
            }
            Some(s) => {
                out.insert(k.clone(), s.clone());
            }
        }
    }
    out
}

fn merge_icons(base: Option<&ThemeIcons>, patch: Option<&ThemeIconsTweak>) -> Option<ThemeIcons> {
    if base.is_none() && patch.is_none() {
        return None;
    }
    let app = match patch.and_then(|p| p.app.as_ref()) {
        None => base.and_then(|b| b.app.clone()),
        Some(opt) => opt.clone(),
    };
    let tray = match patch.and_then(|p| p.tray.as_ref()) {
        None => base.and_then(|b| b.tray.clone()),
        Some(opt) => opt.clone(),
    };
    let empty_map = BTreeMap::new();
    let ui = merge_icon_map(base.map(|b| &b.ui), patch.map_or(&empty_map, |p| &p.ui));
    let files = merge_icon_map(
        base.map(|b| &b.files),
        patch.map_or(&empty_map, |p| &p.files),
    );
    let folders = merge_icon_map(
        base.map(|b| &b.folders),
        patch.map_or(&empty_map, |p| &p.folders),
    );
    let out = ThemeIcons {
        app,
        tray,
        ui,
        files,
        folders,
    };
    (!out.is_empty()).then_some(out)
}

fn merge_fonts(base: Option<&ThemeFonts>, patch: Option<&ThemeFonts>) -> Option<ThemeFonts> {
    if base.is_none() && patch.is_none() {
        return None;
    }
    let mut faces = Vec::new();
    let mut seen = HashSet::new();
    for face in base
        .into_iter()
        .flat_map(|b| b.faces.iter())
        .chain(patch.into_iter().flat_map(|p| p.faces.iter()))
    {
        let key = format!(
            "{}\0{}\0{}\0{}",
            face.family,
            face.src,
            face.weight.as_deref().unwrap_or(""),
            face.style.as_deref().unwrap_or("")
        );
        if seen.insert(key) {
            faces.push(face.clone());
            if faces.len() >= MAX_FONT_FACES {
                break;
            }
        }
    }
    let out = ThemeFonts {
        ui: patch
            .and_then(|p| p.ui.clone())
            .or_else(|| base.and_then(|b| b.ui.clone())),
        prose: patch
            .and_then(|p| p.prose.clone())
            .or_else(|| base.and_then(|b| b.prose.clone())),
        code: patch
            .and_then(|p| p.code.clone())
            .or_else(|| base.and_then(|b| b.code.clone())),
        heading: patch
            .and_then(|p| p.heading.clone())
            .or_else(|| base.and_then(|b| b.heading.clone())),
        faces,
    };
    (!out.is_empty()).then_some(out)
}

fn merge_variant(
    base: Option<&ThemeVariant>,
    patch: Option<&ThemeVariantTweak>,
    base_shared_bgs: &ThemeBackgrounds,
    base_shared_win: Option<&ThemeWindowStyle>,
    base_shared_icons: Option<&ThemeIcons>,
) -> ThemeVariant {
    let mut colors = base.map(|b| b.colors.clone()).unwrap_or_default();
    if let Some(p) = patch {
        for (k, v) in &p.colors {
            colors.insert(k.clone(), v.clone());
        }
    }
    let mut tokens = base.map(|b| b.tokens.clone()).unwrap_or_default();
    if let Some(p) = patch {
        for (k, v) in &p.tokens {
            tokens.insert(k.clone(), v.clone());
        }
    }
    let code = match patch.and_then(|p| p.code.as_ref()) {
        None => base.and_then(|b| b.code.clone()),
        Some(opt) => opt.clone(),
    };

    let mut backgrounds = BTreeMap::new();
    let has_base_bgs = base.is_some_and(|b| !b.backgrounds.is_empty());
    let has_patch_bgs = patch.is_some_and(|p| !p.backgrounds.is_empty());
    if has_base_bgs || has_patch_bgs {
        let mut combined_base = base_shared_bgs.clone();
        if let Some(b) = base {
            for (&r, bg) in &b.backgrounds {
                combined_base.insert(r, bg.clone());
            }
        }
        for region in ThemeBackgroundRegion::ALL {
            match patch.and_then(|p| p.backgrounds.get(&region)) {
                None => {
                    if let Some(bg) = base.and_then(|b| b.backgrounds.get(&region)) {
                        backgrounds.insert(region, bg.clone());
                    }
                }
                Some(region_patch) => {
                    if let Some(merged) =
                        merge_background_entry(combined_base.get(&region), Some(region_patch))
                    {
                        backgrounds.insert(region, merged);
                    }
                }
            }
        }
    }

    let window = if let Some(pw) = patch.and_then(|p| p.window.as_ref()) {
        merge_window(
            base.and_then(|b| b.window.as_ref()).or(base_shared_win),
            Some(pw),
        )
    } else {
        base.and_then(|b| b.window.clone())
    };

    let icons = if let Some(pi) = patch.and_then(|p| p.icons.as_ref()) {
        let base_own = base.and_then(|b| b.icons.as_ref());
        let combined = if base_own.is_some() || base_shared_icons.is_some() {
            let mut ui = base_shared_icons.map(|i| i.ui.clone()).unwrap_or_default();
            let mut files = base_shared_icons
                .map(|i| i.files.clone())
                .unwrap_or_default();
            let mut folders = base_shared_icons
                .map(|i| i.folders.clone())
                .unwrap_or_default();
            if let Some(bo) = base_own {
                ui.extend(bo.ui.clone());
                files.extend(bo.files.clone());
                folders.extend(bo.folders.clone());
            }
            Some(ThemeIcons {
                app: base_own
                    .and_then(|i| i.app.clone())
                    .or_else(|| base_shared_icons.and_then(|i| i.app.clone())),
                tray: base_own
                    .and_then(|i| i.tray.clone())
                    .or_else(|| base_shared_icons.and_then(|i| i.tray.clone())),
                ui,
                files,
                folders,
            })
        } else {
            None
        };
        merge_icons(combined.as_ref(), Some(pi))
    } else {
        base.and_then(|b| b.icons.clone())
    };

    ThemeVariant {
        colors,
        tokens,
        code,
        backgrounds,
        window,
        icons,
    }
}

fn apply_theme_patch_layer(base: Option<&Theme>, patch: &ThemeTweak) -> Theme {
    let pinned = base.and_then(Theme::pinned_mode);
    let empty_bgs = BTreeMap::new();
    let base_shared_bgs = base.map_or(&empty_bgs, |b| &b.backgrounds);
    let has_mode_bg_clear = |r: ThemeBackgroundRegion| {
        matches!(
            patch.light.as_ref().and_then(|v| v.backgrounds.get(&r)),
            Some(None)
        ) || matches!(
            patch.dark.as_ref().and_then(|v| v.backgrounds.get(&r)),
            Some(None)
        )
    };
    let mut shared_bgs = merge_backgrounds(base_shared_bgs, &patch.backgrounds);
    shared_bgs.retain(|&r, _| !has_mode_bg_clear(r));

    let has_mode_win_clear = matches!(
        patch.light.as_ref().and_then(|v| v.window.as_ref()),
        Some(None)
    ) || matches!(
        patch.dark.as_ref().and_then(|v| v.window.as_ref()),
        Some(None)
    );
    let merged_shared_win =
        merge_window(base.and_then(|b| b.window.as_ref()), patch.window.as_ref());
    let shared_win = if has_mode_win_clear {
        None
    } else {
        merged_shared_win.clone()
    };

    let has_mode_icon_override = patch
        .light
        .as_ref()
        .and_then(|v| v.icons.as_ref())
        .is_some()
        || patch.dark.as_ref().and_then(|v| v.icons.as_ref()).is_some();
    let merged_shared_icons =
        merge_icons(base.and_then(|b| b.icons.as_ref()), patch.icons.as_ref());
    let shared_icons = if has_mode_icon_override {
        None
    } else {
        merged_shared_icons.clone()
    };

    let mut tokens = base.map(|b| b.tokens.clone()).unwrap_or_default();
    for (k, v) in &patch.tokens {
        tokens.insert(k.clone(), v.clone());
    }

    let mut sounds = base.map(|b| b.sounds.clone()).unwrap_or_default();
    for (k, v) in &patch.sounds {
        match v {
            None => {
                sounds.remove(k);
            }
            Some(s) => {
                sounds.insert(k.clone(), s.clone());
            }
        }
    }

    let modes: Vec<ThemeMode> = match pinned {
        Some(m) => vec![m],
        None => ThemeMode::ALL.to_vec(),
    };
    let mut light = None;
    let mut dark = None;
    for mode in modes {
        let mut mode_base_bgs = BTreeMap::new();
        for region in ThemeBackgroundRegion::ALL {
            if has_mode_bg_clear(region)
                && let Some(bg) = base_shared_bgs.get(&region)
            {
                mode_base_bgs.insert(region, bg.clone());
            }
        }
        let base_var = base.and_then(|b| match mode {
            ThemeMode::Light => b.light.as_ref(),
            ThemeMode::Dark => b.dark.as_ref(),
        });
        let variant_base_owned = match base_var {
            Some(bv) if !mode_base_bgs.is_empty() => {
                let mut cloned = bv.clone();
                let mut merged = mode_base_bgs;
                merged.extend(cloned.backgrounds);
                cloned.backgrounds = merged;
                Some(cloned)
            }
            Some(bv) => Some(bv.clone()),
            None if !mode_base_bgs.is_empty() => Some(ThemeVariant {
                backgrounds: mode_base_bgs,
                ..Default::default()
            }),
            None => None,
        };
        let mode_win = if has_mode_win_clear {
            merged_shared_win.as_ref()
        } else {
            base.and_then(|b| b.window.as_ref())
        };
        let mode_icons = if has_mode_icon_override {
            merged_shared_icons.as_ref()
        } else {
            base.and_then(|b| b.icons.as_ref())
        };
        let v = merge_variant(
            variant_base_owned.as_ref(),
            patch.variant(mode),
            base_shared_bgs,
            mode_win,
            mode_icons,
        );
        match mode {
            ThemeMode::Light => light = Some(v),
            ThemeMode::Dark => dark = Some(v),
        }
    }

    Theme {
        format: THEME_FORMAT,
        name: base.map_or_else(|| "Kettu".to_owned(), |b| b.name.clone()),
        author: base.and_then(|b| b.author.clone()),
        version: base.and_then(|b| b.version.clone()),
        license: base.and_then(|b| b.license.clone()),
        description: base.and_then(|b| b.description.clone()),
        preview: base.and_then(|b| b.preview.clone()),
        previews_light: base.and_then(|b| b.previews_light.clone()),
        previews_dark: base.and_then(|b| b.previews_dark.clone()),
        fonts: merge_fonts(base.and_then(|b| b.fonts.as_ref()), patch.fonts.as_ref()),
        tokens,
        backgrounds: shared_bgs,
        window: shared_win,
        icons: shared_icons,
        sounds,
        options: base.map(|b| b.options.clone()).unwrap_or_default(),
        min_kettu_version: base.and_then(|b| b.min_kettu_version.clone()),
        light,
        dark,
    }
}

fn apply_range_option_value(mut theme: Theme, target: &str, value: f64) -> Theme {
    let Some((bmin, bmax)) = theme_option_range_bounds(target) else {
        return theme;
    };
    let clamped = value.clamp(bmin, bmax);
    if let Some(token) = target.strip_prefix("tokens.") {
        theme
            .tokens
            .insert(token.to_owned(), ValueToken::Number(clamped));
        for var in [&mut theme.light, &mut theme.dark].into_iter().flatten() {
            if var.tokens.contains_key(token) {
                var.tokens
                    .insert(token.to_owned(), ValueToken::Number(clamped));
            }
        }
        return theme;
    }
    if target == "window.opacity" {
        let mut updated = false;
        if let Some(w) = &mut theme.window {
            w.opacity = Some(clamped);
            updated = true;
        }
        for var in [&mut theme.light, &mut theme.dark].into_iter().flatten() {
            if let Some(w) = &mut var.window {
                w.opacity = Some(clamped);
                updated = true;
            }
        }
        if !updated {
            theme.window = Some(ThemeWindowStyle {
                material: None,
                opacity: Some(clamped),
            });
        }
        return theme;
    }
    if let Some(rest) = target.strip_prefix("backgrounds.") {
        let mut parts = rest.split('.');
        if let (Some(region_s), Some(prop), None) = (parts.next(), parts.next(), parts.next())
            && let Some(region) = ThemeBackgroundRegion::parse(region_s)
        {
            let set_prop = |bg: &mut ThemeBackground| match prop {
                "overlayOpacity" => bg.overlay_opacity = Some(clamped),
                "opacity" => bg.opacity = Some(clamped),
                "blur" => bg.blur = Some(clamped),
                _ => {}
            };
            if let Some(bg) = theme.backgrounds.get_mut(&region) {
                set_prop(bg);
            }
            for var in [&mut theme.light, &mut theme.dark].into_iter().flatten() {
                if let Some(bg) = var.backgrounds.get_mut(&region) {
                    set_prop(bg);
                }
            }
        }
    }
    theme
}

pub(super) fn apply_theme_options(
    base: Option<&Theme>,
    stored: Option<&BTreeMap<String, ThemeOptionValue>>,
) -> Option<Theme> {
    let base = base?;
    if base.options.is_empty() {
        return Some(base.clone());
    }
    let mut current = base.clone();
    for option in &base.options {
        match option {
            ThemeOption::Choice {
                id,
                default,
                choices,
                ..
            } => {
                let val = match stored.and_then(|s| s.get(id)) {
                    Some(ThemeOptionValue::Text(s)) if choices.iter().any(|c| c.value == *s) => {
                        s.as_str()
                    }
                    _ => default.as_str(),
                };
                if let Some(choice) = choices.iter().find(|c| c.value == val)
                    && let Some(patch) = &choice.patch
                {
                    current = apply_theme_patch_layer(Some(&current), &patch.to_tweak());
                }
            }
            ThemeOption::Toggle {
                id,
                default,
                when_true,
                when_false,
                ..
            } => {
                let val = match stored.and_then(|s| s.get(id)) {
                    Some(ThemeOptionValue::Bool(b)) => *b,
                    _ => *default,
                };
                let patch = if val { when_true } else { when_false };
                if let Some(patch) = patch {
                    current = apply_theme_patch_layer(Some(&current), &patch.to_tweak());
                }
            }
            ThemeOption::Range {
                id,
                default,
                min,
                max,
                target,
                ..
            } => {
                let val = match stored.and_then(|s| s.get(id)) {
                    Some(ThemeOptionValue::Number(n)) if n.is_finite() => n.clamp(*min, *max),
                    _ => *default,
                };
                current = apply_range_option_value(current, target, val);
            }
        }
    }
    Some(current)
}

pub(super) fn merge_theme_with_tweak(
    base: Option<&Theme>,
    tweak: Option<&ThemeTweak>,
) -> Option<Theme> {
    let with_options = apply_theme_options(base, tweak.map(|t| &t.options));
    let Some(tweak) = tweak else {
        return with_options;
    };
    if !tweak.has_non_option_tweaks() {
        return with_options;
    }
    Some(apply_theme_patch_layer(with_options.as_ref(), tweak))
}

// ---------------------------------------------------------------------------
// Safe disk scanning, reading, and atomic mutations
// ---------------------------------------------------------------------------

fn is_os_junk(name: &str) -> bool {
    name.eq_ignore_ascii_case(".ds_store") || name.eq_ignore_ascii_case("thumbs.db")
}

fn is_staging_or_replaced(name: &str) -> bool {
    name.starts_with(".staging-") || name.contains(".replaced-")
}

fn is_readme_file(name: &str) -> bool {
    if name.eq_ignore_ascii_case("readme.md") {
        return true;
    }
    let Some(rest) = name
        .strip_prefix("README.")
        .or_else(|| name.strip_prefix("readme."))
    else {
        return false;
    };
    let Some(lang) = rest
        .strip_suffix(".md")
        .or_else(|| rest.strip_suffix(".MD"))
    else {
        return false;
    };
    is_locale_key(lang)
}

fn read_capped_regular_file(path: &Path, max: usize) -> Result<Vec<u8>, &'static str> {
    let meta = fs::symlink_metadata(path).map_err(|_| REQUEST_FAILED)?;
    if !is_regular_single_link_file(&meta) {
        return Err("operation_restricted");
    }
    if meta.len() > max as u64 {
        return Err(REQUEST_FAILED);
    }
    let file = File::open(path).map_err(|_| REQUEST_FAILED)?;
    let opened = file.metadata().map_err(|_| REQUEST_FAILED)?;
    if !is_regular_single_link_file(&opened) {
        return Err("operation_restricted");
    }
    if opened.len() > max as u64 {
        return Err(REQUEST_FAILED);
    }
    let mut buf = Vec::with_capacity(opened.len().min(max as u64) as usize);
    file.take(max as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|_| REQUEST_FAILED)?;
    if buf.len() > max {
        return Err(REQUEST_FAILED);
    }
    Ok(buf)
}

fn scan_theme_package_dir(id: &str, dir: &Path) -> Result<InstalledTheme, &'static str> {
    let mut total_bytes = 0usize;
    let mut file_count = 0usize;
    let mut manifest_text: Option<String> = None;
    let mut assets = BTreeMap::new();
    let mut seen_ci = HashSet::new();

    fn walk(
        cur: &Path,
        prefix: &str,
        depth: usize,
        total_bytes: &mut usize,
        file_count: &mut usize,
        manifest_text: &mut Option<String>,
        assets: &mut BTreeMap<String, AssetKind>,
        seen_ci: &mut HashSet<String>,
    ) -> Result<(), &'static str> {
        if depth > MAX_FOLDER_DEPTH {
            return Err(REQUEST_FAILED);
        }
        let entries = fs::read_dir(cur).map_err(|_| REQUEST_FAILED)?;
        for entry in entries {
            let entry = entry.map_err(|_| REQUEST_FAILED)?;
            let name_os = entry.file_name();
            let Some(name) = name_os.to_str() else {
                return Err(REQUEST_FAILED);
            };
            let rel = if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}/{name}")
            };
            if is_os_junk(name) || rel == "__MACOSX" {
                continue;
            }
            if !safe_theme_package_path(&rel) {
                return Err("operation_restricted");
            }
            let full = cur.join(name);
            let meta = fs::symlink_metadata(&full).map_err(|_| REQUEST_FAILED)?;
            if is_symlink_or_reparse(&meta) {
                return Err("operation_restricted");
            }
            if meta.is_dir() {
                if rel == "components" {
                    return Err("unsupported_op");
                }
                walk(
                    &full,
                    &rel,
                    depth + 1,
                    total_bytes,
                    file_count,
                    manifest_text,
                    assets,
                    seen_ci,
                )?;
                continue;
            }
            if !is_regular_single_link_file(&meta) {
                return Err("operation_restricted");
            }
            let ci_key: String = rel.nfc().collect::<String>().to_lowercase();
            if !seen_ci.insert(ci_key) {
                return Err(REQUEST_FAILED);
            }
            *file_count += 1;
            if *file_count > THEME_PACKAGE_MAX_FILES {
                return Err(REQUEST_FAILED);
            }
            let remaining = THEME_PACKAGE_MAX_BYTES.saturating_sub(*total_bytes);
            if rel == "theme.css" || rel.starts_with("components/") {
                return Err("unsupported_op");
            }
            if rel == "theme.json" {
                let bytes = read_capped_regular_file(&full, THEME_MAX_BYTES.min(remaining))?;
                *total_bytes += bytes.len();
                let text = String::from_utf8(bytes).map_err(|_| REQUEST_FAILED)?;
                *manifest_text = Some(text);
                continue;
            }
            if is_readme_file(&rel) {
                let bytes = read_capped_regular_file(&full, THEME_README_MAX_BYTES.min(remaining))?;
                *total_bytes += bytes.len();
                continue;
            }
            if rel == "listing.json" {
                let bytes = read_capped_regular_file(&full, LISTING_FILE_MAX_BYTES.min(remaining))?;
                *total_bytes += bytes.len();
                continue;
            }
            if rel.starts_with("assets/") {
                let (kind, _) = classify_theme_asset(&rel).ok_or(REQUEST_FAILED)?;
                if kind == AssetKind::Svg {
                    return Err("unsupported_op");
                }
                let cap = kind.max_bytes().min(remaining);
                let bytes = read_capped_regular_file(&full, cap)?;
                let validated =
                    validate_non_svg_asset_bytes(&rel, &bytes, None).ok_or(REQUEST_FAILED)?;
                *total_bytes += bytes.len();
                assets.insert(rel, validated);
                continue;
            }
            return Err(REQUEST_FAILED);
        }
        Ok(())
    }

    walk(
        dir,
        "",
        0,
        &mut total_bytes,
        &mut file_count,
        &mut manifest_text,
        &mut assets,
        &mut seen_ci,
    )?;

    let text = manifest_text.ok_or(REQUEST_FAILED)?;
    let (theme, refs) = parse_theme_manifest(&text).ok_or(REQUEST_FAILED)?;
    if theme.min_kettu_version.is_some() {
        return Err("unsupported_version");
    }
    for r in refs {
        let Some(&found) = assets.get(&r.asset) else {
            return Err(REQUEST_FAILED);
        };
        if !r.kinds.contains(&found) {
            return Err(REQUEST_FAILED);
        }
    }

    Ok(InstalledTheme {
        id: id.to_owned(),
        theme,
        is_package: true,
        package_bytes: total_bytes,
        package_files: file_count,
        assets,
        marketplace: None,
        github: None,
    })
}

fn scan_theme_json_file(id: &str, path: &Path) -> Result<InstalledTheme, &'static str> {
    let bytes = read_capped_regular_file(path, THEME_MAX_BYTES)?;
    let len = bytes.len();
    let text = String::from_utf8(bytes).map_err(|_| REQUEST_FAILED)?;
    let (theme, refs) = parse_theme_manifest(&text).ok_or(REQUEST_FAILED)?;
    if theme.min_kettu_version.is_some() {
        return Err("unsupported_version");
    }
    if !refs.is_empty() {
        return Err(REQUEST_FAILED);
    }
    Ok(InstalledTheme {
        id: id.to_owned(),
        theme,
        is_package: false,
        package_bytes: len,
        package_files: 1,
        assets: BTreeMap::new(),
        marketplace: None,
        github: None,
    })
}

fn scan_tweak_dir(
    dir: &Path,
    base: Option<&InstalledTheme>,
) -> Result<Option<LoadedTweak>, &'static str> {
    let mut total_bytes = 0usize;
    let mut file_count = 0usize;
    let mut asset_bytes = 0usize;
    let mut tweak_json: Option<String> = None;
    let mut assets = BTreeMap::new();

    fn walk(
        cur: &Path,
        prefix: &str,
        depth: usize,
        total_bytes: &mut usize,
        file_count: &mut usize,
        asset_bytes: &mut usize,
        tweak_json: &mut Option<String>,
        assets: &mut BTreeMap<String, AssetKind>,
    ) -> Result<(), &'static str> {
        if depth > MAX_FOLDER_DEPTH {
            return Err(REQUEST_FAILED);
        }
        let entries = fs::read_dir(cur).map_err(|_| REQUEST_FAILED)?;
        for entry in entries {
            let entry = entry.map_err(|_| REQUEST_FAILED)?;
            let name_os = entry.file_name();
            let Some(name) = name_os.to_str() else {
                return Err(REQUEST_FAILED);
            };
            let rel = if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}/{name}")
            };
            if is_os_junk(name) {
                continue;
            }
            if !safe_theme_package_path(&rel) {
                return Err("operation_restricted");
            }
            let full = cur.join(name);
            let meta = fs::symlink_metadata(&full).map_err(|_| REQUEST_FAILED)?;
            if is_symlink_or_reparse(&meta) {
                return Err("operation_restricted");
            }
            if meta.is_dir() {
                walk(
                    &full,
                    &rel,
                    depth + 1,
                    total_bytes,
                    file_count,
                    asset_bytes,
                    tweak_json,
                    assets,
                )?;
                continue;
            }
            if !is_regular_single_link_file(&meta) {
                return Err("operation_restricted");
            }
            *file_count += 1;
            if *file_count > THEME_PACKAGE_MAX_FILES {
                return Err(REQUEST_FAILED);
            }
            let remaining = THEME_PACKAGE_MAX_BYTES.saturating_sub(*total_bytes);
            if rel == "theme.css" {
                return Err("unsupported_op");
            }
            if rel == "tweak.json" {
                let bytes = read_capped_regular_file(&full, THEME_MAX_BYTES.min(remaining))?;
                *total_bytes += bytes.len();
                let text = String::from_utf8(bytes).map_err(|_| REQUEST_FAILED)?;
                *tweak_json = Some(text);
                continue;
            }
            if rel.starts_with(THEME_TWEAK_ASSET_PREFIX) {
                let (kind, _) = classify_theme_asset(&rel).ok_or(REQUEST_FAILED)?;
                if kind == AssetKind::Svg {
                    return Err("unsupported_op");
                }
                let cap = kind.max_bytes().min(remaining);
                let bytes = read_capped_regular_file(&full, cap)?;
                let validated =
                    validate_non_svg_asset_bytes(&rel, &bytes, None).ok_or(REQUEST_FAILED)?;
                *total_bytes += bytes.len();
                *asset_bytes += bytes.len();
                assets.insert(rel, validated);
                continue;
            }
            return Err(REQUEST_FAILED);
        }
        Ok(())
    }

    walk(
        dir,
        "",
        0,
        &mut total_bytes,
        &mut file_count,
        &mut asset_bytes,
        &mut tweak_json,
        &mut assets,
    )?;

    if file_count == 0 {
        return Ok(None);
    }

    let mut available = assets.clone();
    if let Some(base) = base {
        for (k, &v) in &base.assets {
            available.entry(k.clone()).or_insert(v);
        }
    }

    let raw_value: Value = match tweak_json {
        Some(text) => serde_json::from_str(&text).map_err(|_| REQUEST_FAILED)?,
        None => json!({ "version": THEME_TWEAK_VERSION }),
    };
    let tweak = parse_and_validate_tweak(&raw_value, base.map(|b| &b.theme), &available)
        .ok_or(REQUEST_FAILED)?;
    if tweak.is_empty() && assets.is_empty() {
        return Ok(None);
    }
    Ok(Some(LoadedTweak {
        tweak,
        assets,
        asset_bytes,
    }))
}

fn read_theme_sources(profile: &Path) -> Result<ThemeSources, &'static str> {
    let path = profile.join("theme-sources.json");
    let meta = match fs::symlink_metadata(&path) {
        Ok(m) => m,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(ThemeSources::default()),
        Err(_) => return Err(REQUEST_FAILED),
    };
    if !is_regular_single_link_file(&meta) {
        return Err("operation_restricted");
    }
    if meta.len() > MAX_THEME_SOURCES_BYTES {
        return Err(REQUEST_FAILED);
    }
    let bytes = read_capped_regular_file(&path, MAX_THEME_SOURCES_BYTES as usize)?;
    let raw: Value = serde_json::from_slice(&bytes).map_err(|_| REQUEST_FAILED)?;
    let obj = raw.as_object().ok_or(REQUEST_FAILED)?;
    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        return Err(REQUEST_FAILED);
    }

    let mut sources = ThemeSources::default();
    if let Some(cat) = obj.get("catalog").and_then(Value::as_object) {
        for (id, v) in cat {
            if is_theme_id(id)
                && let Some(ver) = plain_text(v, MAX_VERSION)
                && is_semver_like(&ver)
            {
                sources.catalog.insert(id.clone(), ver);
            }
        }
    }
    if let Some(mkt) = obj.get("marketplace").and_then(Value::as_object) {
        for (id, v) in mkt {
            let Some(mobj) = v.as_object() else {
                continue;
            };
            let (Some(listing_id), Some(version)) = (
                mobj.get("listingId").and_then(Value::as_str),
                mobj.get("version").and_then(Value::as_str),
            ) else {
                continue;
            };
            if !is_theme_id(id) || listing_id.is_empty() || !is_semver_like(version) {
                continue;
            }
            let handle = mobj
                .get("handle")
                .and_then(Value::as_str)
                .filter(|h| !h.is_empty() && h.len() <= 64)
                .map(str::to_owned);
            let official = mobj.get("official").and_then(Value::as_bool) == Some(true);
            sources.marketplace.insert(
                id.clone(),
                MarketplaceSource {
                    listing_id: listing_id.to_owned(),
                    version: version.to_owned(),
                    handle,
                    official,
                },
            );
        }
    }
    if let Some(gh) = obj.get("github").and_then(Value::as_object) {
        for (id, v) in gh {
            let Some(gobj) = v.as_object() else {
                continue;
            };
            let (Some(url), Some(repo)) = (
                gobj.get("url").and_then(Value::as_str),
                gobj.get("repo").and_then(Value::as_str),
            ) else {
                continue;
            };
            if !is_theme_id(id)
                || url.is_empty()
                || url.len() > 512
                || !url.starts_with("https://github.com/")
                || !is_github_repo(repo)
            {
                continue;
            }
            let ref_name = gobj
                .get("ref")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && s.len() <= 200)
                .map(str::to_owned);
            let subpath = gobj
                .get("subpath")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && s.len() <= 512)
                .map(str::to_owned);
            let commit = gobj
                .get("commit")
                .and_then(Value::as_str)
                .filter(|s| {
                    s.len() == 40
                        && s.bytes()
                            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                })
                .map(str::to_owned);
            sources.github.insert(
                id.clone(),
                GithubSource {
                    url: url.to_owned(),
                    repo: repo.to_owned(),
                    ref_name,
                    subpath,
                    commit,
                },
            );
        }
    }
    Ok(sources)
}

fn is_github_repo(s: &str) -> bool {
    let mut parts = s.split('/');
    let (Some(owner), Some(repo), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    let valid_part = |p: &str| {
        !p.is_empty()
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    };
    valid_part(owner) && valid_part(repo)
}

/// Loads all installed themes, tweaks, and sources from `<profile>`.
pub(super) fn load_theme_store(profile: &Path) -> Result<LoadedThemeStore, &'static str> {
    let sources = read_theme_sources(profile)?;

    let mut installed = Vec::new();
    let themes_dir = profile.join("themes");
    match fs::symlink_metadata(&themes_dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("operation_restricted");
            }
            let mut candidates: BTreeMap<String, (bool, PathBuf)> = BTreeMap::new();
            let entries = fs::read_dir(&themes_dir).map_err(|_| REQUEST_FAILED)?;
            for entry in entries {
                let entry = entry.map_err(|_| REQUEST_FAILED)?;
                let name_os = entry.file_name();
                let Some(name) = name_os.to_str() else {
                    return Err(REQUEST_FAILED);
                };
                if is_os_junk(name) {
                    continue;
                }
                if is_staging_or_replaced(name) {
                    return Err("conflict");
                }
                let full = themes_dir.join(name);
                let emeta = fs::symlink_metadata(&full).map_err(|_| REQUEST_FAILED)?;
                if is_symlink_or_reparse(&emeta) {
                    return Err("operation_restricted");
                }
                if emeta.is_dir() {
                    if is_theme_id(name) && name != BUILTIN_THEME_ID {
                        candidates.insert(name.to_owned(), (true, full));
                    }
                } else if emeta.is_file()
                    && let Some(id) = name.strip_suffix(".json")
                    && is_theme_id(id)
                    && id != BUILTIN_THEME_ID
                {
                    // Folder package takes precedence over `<id>.json`.
                    candidates.entry(id.to_owned()).or_insert((false, full));
                }
            }
            for (id, (is_pkg, path)) in candidates {
                let mut item = if is_pkg {
                    scan_theme_package_dir(&id, &path)?
                } else {
                    scan_theme_json_file(&id, &path)?
                };
                item.marketplace = sources.marketplace.get(&id).cloned();
                item.github = sources.github.get(&id).cloned();
                installed.push(item);
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(REQUEST_FAILED),
    }

    installed.sort_by(|a, b| {
        a.theme
            .name
            .to_lowercase()
            .cmp(&b.theme.name.to_lowercase())
            .then_with(|| a.theme.name.cmp(&b.theme.name))
            .then_with(|| a.id.cmp(&b.id))
    });

    let mut tweaks = BTreeMap::new();
    let tweaks_dir = profile.join("theme-tweaks");
    match fs::symlink_metadata(&tweaks_dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("operation_restricted");
            }
            let entries = fs::read_dir(&tweaks_dir).map_err(|_| REQUEST_FAILED)?;
            for entry in entries {
                let entry = entry.map_err(|_| REQUEST_FAILED)?;
                let name_os = entry.file_name();
                let Some(name) = name_os.to_str() else {
                    return Err(REQUEST_FAILED);
                };
                if is_os_junk(name) {
                    continue;
                }
                if is_staging_or_replaced(name) {
                    return Err("conflict");
                }
                let full = tweaks_dir.join(name);
                let emeta = fs::symlink_metadata(&full).map_err(|_| REQUEST_FAILED)?;
                if is_symlink_or_reparse(&emeta) {
                    return Err("operation_restricted");
                }
                if !emeta.is_dir() || !is_theme_id(name) {
                    continue;
                }
                let base = if name == BUILTIN_THEME_ID {
                    None
                } else {
                    installed.iter().find(|i| i.id == name)
                };
                if let Some(loaded) = scan_tweak_dir(&full, base)? {
                    tweaks.insert(name.to_owned(), loaded);
                }
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(REQUEST_FAILED),
    }

    Ok(LoadedThemeStore {
        installed,
        tweaks,
        sources,
    })
}

/// Resolves and reads a package or tweak asset from disk, checking every path
/// component for symlinks and revalidating magic bytes.
pub(super) fn read_package_asset_bytes(
    profile: &Path,
    store: &LoadedThemeStore,
    owner: &str,
    asset_path: &str,
    allowed: &[AssetKind],
) -> Result<(Vec<u8>, &'static str), &'static str> {
    if !safe_theme_package_path(asset_path) || !asset_path.starts_with("assets/") {
        return Err("conflict");
    }
    let root = if asset_path.starts_with(THEME_TWEAK_ASSET_PREFIX) {
        if !store.tweaks.contains_key(owner) {
            return Err("conflict");
        }
        profile.join("theme-tweaks").join(owner)
    } else {
        let Some(item) = store.theme_by_id(owner) else {
            return Err("conflict");
        };
        if !item.is_package {
            return Err("conflict");
        }
        profile.join("themes").join(owner)
    };

    let root_meta = fs::symlink_metadata(&root).map_err(|_| "conflict")?;
    if is_symlink_or_reparse(&root_meta) || !root_meta.is_dir() {
        return Err("conflict");
    }
    let mut current = root;
    let parts: Vec<&str> = asset_path.split('/').collect();
    for (idx, part) in parts.iter().enumerate() {
        current = current.join(part);
        let meta = fs::symlink_metadata(&current).map_err(|_| "conflict")?;
        if is_symlink_or_reparse(&meta) {
            return Err("conflict");
        }
        let is_last = idx + 1 == parts.len();
        if is_last {
            if !is_regular_single_link_file(&meta) {
                return Err("conflict");
            }
        } else if !meta.is_dir() {
            return Err("conflict");
        }
    }

    let (kind, _) = classify_theme_asset(asset_path).ok_or("conflict")?;
    if !allowed.contains(&kind) {
        return Err("conflict");
    }
    let ceiling = kind.max_bytes();
    let bytes = read_capped_regular_file(&current, ceiling).map_err(|_| "conflict")?;
    if validate_non_svg_asset_bytes(asset_path, &bytes, Some(allowed)).is_none() {
        return Err("conflict");
    }
    let mime = theme_asset_mime_type(asset_path, kind == AssetKind::Code).ok_or("conflict")?;
    Ok((bytes, mime))
}

fn remove_dir_safe(dir: &Path) -> Result<(), &'static str> {
    let meta = match fs::symlink_metadata(dir) {
        Ok(m) => m,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(REQUEST_FAILED),
    };
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return Err(REQUEST_FAILED);
    }
    fs::remove_dir_all(dir).map_err(|_| REQUEST_FAILED)
}

fn ensure_safe_dir_chain(profile: &Path, subdirs: &[&str]) -> Result<PathBuf, &'static str> {
    let mut cur = profile.to_path_buf();
    for sub in subdirs {
        cur = cur.join(sub);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                    return Err(REQUEST_FAILED);
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&cur).map_err(|_| REQUEST_FAILED)?;
            }
            Err(_) => return Err(REQUEST_FAILED),
        }
    }
    Ok(cur)
}

/// Validates and atomically persists a per-theme tweak (`tweak.json`), or
/// removes the empty tweak directory when no tweaks or tweak assets remain.
pub(super) fn save_tweak(
    profile: &Path,
    store: &mut LoadedThemeStore,
    id: &str,
    draft: ThemeTweak,
) -> Result<(), &'static str> {
    if !is_theme_id(id) || (id != BUILTIN_THEME_ID && store.theme_by_id(id).is_none()) {
        return Err("invalid_request");
    }
    let available = store.available_assets(id);
    let base_theme = store.theme_by_id(id).map(|b| &b.theme);
    let raw_json = draft.to_json();
    let validated =
        parse_and_validate_tweak(&raw_json, base_theme, &available).ok_or("invalid_request")?;

    let mut manifest_text =
        serde_json::to_string_pretty(&validated.to_json()).map_err(|_| REQUEST_FAILED)?;
    manifest_text.push('\n');
    if manifest_text.len() > THEME_MAX_BYTES {
        return Err("invalid_request");
    }

    let existing = store.tweaks.get(id);
    let existing_asset_count = existing.map_or(0, |t| t.assets.len());
    let existing_asset_bytes = existing.map_or(0, |t| t.asset_bytes);
    let base_bytes = store.theme_by_id(id).map_or(0, |b| b.package_bytes);
    let base_files = store.theme_by_id(id).map_or(0, |b| b.package_files);
    if base_bytes + existing_asset_bytes + manifest_text.len() > THEME_PACKAGE_MAX_BYTES
        || base_files + existing_asset_count + 1 > THEME_PACKAGE_MAX_FILES
    {
        return Err("invalid_request");
    }

    let dir = profile.join("theme-tweaks").join(id);
    if validated.is_empty() && existing_asset_count == 0 {
        remove_dir_safe(&dir)?;
        store.tweaks.remove(id);
        return Ok(());
    }

    let target_dir = ensure_safe_dir_chain(profile, &["theme-tweaks", id])?;
    write_file_atomic(&target_dir.join("tweak.json"), manifest_text.as_bytes())?;
    let assets = existing.map(|t| t.assets.clone()).unwrap_or_default();
    store.tweaks.insert(
        id.to_owned(),
        LoadedTweak {
            tweak: validated,
            assets,
            asset_bytes: existing_asset_bytes,
        },
    );
    Ok(())
}

/// Removes `<profile>/theme-tweaks/<id>` atomically and updates `store`.
pub(super) fn clear_tweak(
    profile: &Path,
    store: &mut LoadedThemeStore,
    id: &str,
) -> Result<(), &'static str> {
    if !is_theme_id(id) {
        return Err("invalid_request");
    }
    let dir = profile.join("theme-tweaks").join(id);
    remove_dir_safe(&dir)?;
    store.tweaks.remove(id);
    Ok(())
}

/// Removes `<profile>/themes/<id>.json` and `<profile>/themes/<id>/` and prunes
/// `theme-sources.json` if needed, matching `ThemeStore::deleteTheme`.
pub(super) fn remove_theme(
    profile: &Path,
    store: &mut LoadedThemeStore,
    id: &str,
) -> Result<(), &'static str> {
    if !is_theme_id(id) || id == BUILTIN_THEME_ID || store.theme_by_id(id).is_none() {
        return Err("not_found");
    }
    let json_path = profile.join("themes").join(format!("{id}.json"));
    match fs::symlink_metadata(&json_path) {
        Ok(meta) => {
            if !is_regular_single_link_file(&meta) {
                return Err(REQUEST_FAILED);
            }
            fs::remove_file(&json_path).map_err(|_| REQUEST_FAILED)?;
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(REQUEST_FAILED),
    }
    let pkg_dir = profile.join("themes").join(id);
    remove_dir_safe(&pkg_dir)?;

    store.installed.retain(|item| item.id != id);

    let had_source = store.sources.catalog.remove(id).is_some()
        || store.sources.marketplace.remove(id).is_some()
        || store.sources.github.remove(id).is_some();
    if had_source {
        let kept_ids: BTreeSet<String> = store.installed.iter().map(|i| i.id.clone()).collect();
        store.sources.catalog.retain(|k, _| kept_ids.contains(k));
        store
            .sources
            .marketplace
            .retain(|k, _| kept_ids.contains(k));
        store.sources.github.retain(|k, _| kept_ids.contains(k));

        let mut catalog = Map::new();
        for (k, v) in &store.sources.catalog {
            catalog.insert(k.clone(), Value::String(v.clone()));
        }
        let mut marketplace = Map::new();
        for (k, v) in &store.sources.marketplace {
            marketplace.insert(k.clone(), v.to_json());
        }
        let mut doc = Map::new();
        doc.insert("version".into(), Value::from(1));
        doc.insert("catalog".into(), Value::Object(catalog));
        doc.insert("marketplace".into(), Value::Object(marketplace));
        if !store.sources.github.is_empty() {
            let mut github = Map::new();
            for (k, v) in &store.sources.github {
                github.insert(k.clone(), v.to_json());
            }
            doc.insert("github".into(), Value::Object(github));
        }
        let mut text =
            serde_json::to_string_pretty(&Value::Object(doc)).map_err(|_| REQUEST_FAILED)?;
        text.push('\n');
        write_file_atomic(&profile.join("theme-sources.json"), text.as_bytes())?;
    }
    Ok(())
}
