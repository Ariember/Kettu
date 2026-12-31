//! Local `settings.themeState` handler for clean cold profiles using the
//! built-in theme.
//!
//! Any installed custom theme, per-theme tweak, staging/recovery directory,
//! safe-mode request, symlink, or unreadable theme metadata delegates to the
//! Node host (`Err("needs_host")`) so custom themes and tweaks are never lost
//! or misrepresented.

use std::fs;
use std::io;
use std::path::Path;

use serde_json::{Map, Value, json};

use super::{NEEDS_HOST, is_regular_single_link_file, is_symlink_or_reparse, is_theme_id};

const BUILTIN_THEME_ID: &str = "kettu";
const MAX_ICONS: usize = 4096;
const MAX_ICON_NAME_LEN: usize = 96;
const MAX_THEME_SOURCES_BYTES: u64 = 512 * 1024;
const MIN_CONTRAST_AA: f64 = 4.5;

// Matches `codeChoices` in `native/desktop/preview/live-theme-edit.ts`, sorted
// by English label (`localeCompare(b, 'en')`).
const CODE_CHOICES: &[(&str, &str)] = &[
    ("andromeeda", "Andromeeda (dark)"),
    ("aurora-x", "Aurora X (dark)"),
    ("ayu-dark", "Ayu Dark (dark)"),
    ("ayu-light", "Ayu Light (light)"),
    ("ayu-mirage", "Ayu Mirage (dark)"),
    ("catppuccin-frappe", "Catppuccin Frapp\u{e9} (dark)"),
    ("catppuccin-latte", "Catppuccin Latte (light)"),
    ("catppuccin-macchiato", "Catppuccin Macchiato (dark)"),
    ("catppuccin-mocha", "Catppuccin Mocha (dark)"),
    ("dark-plus", "Dark Plus (dark)"),
    ("dracula", "Dracula Theme (dark)"),
    ("dracula-soft", "Dracula Theme Soft (dark)"),
    ("everforest-dark", "Everforest Dark (dark)"),
    ("everforest-light", "Everforest Light (light)"),
    ("github-dark", "GitHub Dark (dark)"),
    ("github-dark-default", "GitHub Dark Default (dark)"),
    ("github-dark-dimmed", "GitHub Dark Dimmed (dark)"),
    (
        "github-dark-high-contrast",
        "GitHub Dark High Contrast (dark)",
    ),
    ("github-light", "GitHub Light (light)"),
    ("github-light-default", "GitHub Light Default (light)"),
    (
        "github-light-high-contrast",
        "GitHub Light High Contrast (light)",
    ),
    ("gruvbox-dark-hard", "Gruvbox Dark Hard (dark)"),
    ("gruvbox-dark-medium", "Gruvbox Dark Medium (dark)"),
    ("gruvbox-dark-soft", "Gruvbox Dark Soft (dark)"),
    ("gruvbox-light-hard", "Gruvbox Light Hard (light)"),
    ("gruvbox-light-medium", "Gruvbox Light Medium (light)"),
    ("gruvbox-light-soft", "Gruvbox Light Soft (light)"),
    ("horizon", "Horizon (dark)"),
    ("horizon-bright", "Horizon Bright (light)"),
    ("houston", "Houston (dark)"),
    ("kanagawa-dragon", "Kanagawa Dragon (dark)"),
    ("kanagawa-lotus", "Kanagawa Lotus (light)"),
    ("kanagawa-wave", "Kanagawa Wave (dark)"),
    ("laserwave", "LaserWave (dark)"),
    ("light-plus", "Light Plus (light)"),
    ("material-theme", "Material Theme (dark)"),
    ("material-theme-darker", "Material Theme Darker (dark)"),
    ("material-theme-lighter", "Material Theme Lighter (light)"),
    ("material-theme-ocean", "Material Theme Ocean (dark)"),
    (
        "material-theme-palenight",
        "Material Theme Palenight (dark)",
    ),
    ("min-dark", "Min Dark (dark)"),
    ("min-light", "Min Light (light)"),
    ("monokai", "Monokai (dark)"),
    ("night-owl", "Night Owl (dark)"),
    ("night-owl-light", "Night Owl Light (light)"),
    ("nord", "Nord (dark)"),
    ("one-dark-pro", "One Dark Pro (dark)"),
    ("one-light", "One Light (light)"),
    ("plastic", "Plastic (dark)"),
    ("poimandres", "Poimandres (dark)"),
    ("red", "Red (dark)"),
    ("rose-pine", "Ros\u{e9} Pine (dark)"),
    ("rose-pine-dawn", "Ros\u{e9} Pine Dawn (light)"),
    ("rose-pine-moon", "Ros\u{e9} Pine Moon (dark)"),
    ("slack-dark", "Slack Dark (dark)"),
    ("slack-ochin", "Slack Ochin (light)"),
    ("snazzy-light", "Snazzy Light (light)"),
    ("solarized-dark", "Solarized Dark (dark)"),
    ("solarized-light", "Solarized Light (light)"),
    ("synthwave-84", "Synthwave '84 (dark)"),
    ("tokyo-night", "Tokyo Night (dark)"),
    ("vesper", "Vesper (dark)"),
    ("vitesse-black", "Vitesse Black (dark)"),
    ("vitesse-dark", "Vitesse Dark (dark)"),
    ("vitesse-light", "Vitesse Light (light)"),
];

pub(super) fn handle_theme_state(
    profile: &Path,
    snapshot: &Value,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    validate_theme_state_request(data)?;

    // Safe mode carries in-memory recovery state paired with `themeExitSafeMode`,
    // so let the Node host own safe-mode transitions.
    if data.contains_key("safeMode") {
        return Err(NEEDS_HOST);
    }

    ensure_clean_builtin_theme_dirs(profile)?;

    let appearance = snapshot.get("appearance");
    let chosen = appearance
        .and_then(|a| a.get("colorTheme"))
        .and_then(Value::as_str)
        .filter(|id| is_theme_id(id))
        .unwrap_or(BUILTIN_THEME_ID);
    let fallback = chosen != BUILTIN_THEME_ID;
    let mix = read_theme_mix(appearance);
    let manifest = build_builtin_manifest(chosen, fallback, mix);
    Ok((json!({ "manifest": manifest }), None))
}

fn validate_theme_state_request(data: &Map<String, Value>) -> Result<(), &'static str> {
    for key in data.keys() {
        if key != "action" && key != "icons" && key != "safeMode" {
            return Err("unexpected_field");
        }
    }
    if let Some(reason) = data.get("safeMode") {
        let Some(s) = reason.as_str() else {
            return Err("invalid_request");
        };
        if s != "flag" && s != "shortcut" {
            return Err("invalid_request");
        }
    }
    if let Some(icons) = data.get("icons") {
        let Some(arr) = icons.as_array() else {
            return Err("invalid_request");
        };
        if arr.len() > MAX_ICONS {
            return Err("invalid_request");
        }
        for item in arr {
            let Some(name) = item.as_str() else {
                return Err("invalid_request");
            };
            if name.is_empty()
                || name.len() > MAX_ICON_NAME_LEN
                || !name.bytes().all(|b| b.is_ascii_alphanumeric())
            {
                return Err("invalid_request");
            }
        }
    }
    Ok(())
}

fn ensure_clean_builtin_theme_dirs(profile: &Path) -> Result<(), &'static str> {
    ensure_empty_theme_dir(&profile.join("themes"))?;
    ensure_empty_theme_dir(&profile.join("theme-tweaks"))?;

    let sources = profile.join("theme-sources.json");
    match fs::symlink_metadata(&sources) {
        Ok(meta) => {
            if !is_regular_single_link_file(&meta) || meta.len() > MAX_THEME_SOURCES_BYTES {
                return Err(NEEDS_HOST);
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(NEEDS_HOST),
    }
    Ok(())
}

fn ensure_empty_theme_dir(dir: &Path) -> Result<(), &'static str> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(NEEDS_HOST);
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(NEEDS_HOST),
    }
    let entries = fs::read_dir(dir).map_err(|_| NEEDS_HOST)?;
    for entry in entries {
        let entry = entry.map_err(|_| NEEDS_HOST)?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            return Err(NEEDS_HOST);
        };
        if name_str.eq_ignore_ascii_case(".ds_store") || name_str.eq_ignore_ascii_case("thumbs.db")
        {
            continue;
        }
        // Any custom theme file, package folder, tweak folder, or staging/recovery
        // artifact delegates to the Node host so user themes are never hidden.
        return Err(NEEDS_HOST);
    }
    Ok(())
}

fn normalize_mix_choice(value: Option<&Value>) -> String {
    match value.and_then(Value::as_str) {
        Some("theme") => "theme".to_owned(),
        Some("builtin") | Some(BUILTIN_THEME_ID) => "builtin".to_owned(),
        Some(id) if is_theme_id(id) => id.to_owned(),
        _ => "theme".to_owned(),
    }
}

fn read_theme_mix(appearance: Option<&Value>) -> Value {
    let app = appearance.and_then(Value::as_object);
    let raw_mix = app
        .and_then(|a| a.get("themeMix"))
        .and_then(Value::as_object);

    let backgrounds = normalize_mix_choice(
        raw_mix.and_then(|m| m.get("backgrounds").or_else(|| m.get("background"))),
    );
    let file_icons = normalize_mix_choice(raw_mix.and_then(|m| m.get("fileIcons")));
    let sounds = normalize_mix_choice(raw_mix.and_then(|m| m.get("sounds")));
    let code = normalize_mix_choice(raw_mix.and_then(|m| m.get("code")));

    let app_icon = app.is_some_and(|a| {
        a.get("appIcon").and_then(Value::as_str) == Some("theme")
            || a.get("useThemeAppIcon") == Some(&Value::Bool(true))
    }) || raw_mix.is_some_and(|m| m.get("appIcon") == Some(&Value::Bool(true)));

    let tray_icon = app.is_some_and(|a| {
        a.get("trayIconStyle").and_then(Value::as_str) == Some("theme")
            || a.get("useThemeTrayIcon") == Some(&Value::Bool(true))
    }) || raw_mix.is_some_and(|m| m.get("trayIcon") == Some(&Value::Bool(true)));

    let mut components = Map::new();
    if let Some(picks) = app
        .and_then(|a| a.get("themeComponents"))
        .and_then(Value::as_object)
    {
        for (k, v) in picks {
            if let Some(id) = v.as_str()
                && is_theme_id(id)
            {
                components.insert(k.clone(), Value::String(id.to_owned()));
            }
        }
    }

    json!({
        "backgrounds": backgrounds,
        "fileIcons": file_icons,
        "sounds": sounds,
        "code": code,
        "appIcon": app_icon,
        "trayIcon": tray_icon,
        "components": Value::Object(components),
    })
}

#[derive(Clone, Copy)]
struct Rgba {
    r: f64,
    g: f64,
    b: f64,
    a: f64,
}

fn composite_over(fg: Rgba, bg: Rgba) -> Rgba {
    let a = fg.a;
    Rgba {
        r: fg.r * a + bg.r * (1.0 - a),
        g: fg.g * a + bg.g * (1.0 - a),
        b: fg.b * a + bg.b * (1.0 - a),
        a: 1.0,
    }
}

fn srgb_to_linear(channel: f64) -> f64 {
    if channel <= 0.04045 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

fn relative_luminance(c: Rgba) -> f64 {
    0.2126 * srgb_to_linear(c.r) + 0.7152 * srgb_to_linear(c.g) + 0.0722 * srgb_to_linear(c.b)
}

fn contrast_ratio(fg: Rgba, bg: Rgba) -> f64 {
    let eff_fg = if fg.a < 1.0 {
        composite_over(fg, bg)
    } else {
        fg
    };
    let l1 = relative_luminance(eff_fg);
    let l2 = relative_luminance(bg);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

fn to_hex_over(color: Rgba, under: Rgba) -> String {
    let blended = if color.a < 1.0 {
        composite_over(color, under)
    } else {
        color
    };
    let r = (blended.r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (blended.g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (blended.b.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn inline_editor_state(fg_str: &str, bg_str: &str, fg: Rgba, bg: Rgba, surface: Rgba) -> Value {
    let effective_bg = composite_over(bg, surface);
    let ratio = contrast_ratio(fg, effective_bg);
    json!({
        "preset": "theme",
        "fg": fg_str,
        "bg": bg_str,
        "foreground": to_hex_over(fg, surface),
        "background": to_hex_over(bg, surface),
        "ratio": ratio,
        "meets": ratio >= MIN_CONTRAST_AA,
    })
}

fn empty_variant() -> Value {
    json!({
        "colors": {},
        "values": {},
        "cover": null,
        "reduceMotion": false,
        "backgrounds": {},
        "app": null,
        "tray": null,
        "ui": {},
        "files": {},
        "folders": {},
        "code": null,
        "syntax": {},
    })
}

fn build_builtin_manifest(chosen: &str, fallback: bool, mix: Value) -> Value {
    // Matches `native/desktop/assets/tokens.css` built-in inline code & surface colors.
    let light_surface = Rgba {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 1.0,
    };
    let light_fg = Rgba {
        r: 0xa8 as f64 / 255.0,
        g: 0x43 as f64 / 255.0,
        b: 0x1c as f64 / 255.0,
        a: 1.0,
    };
    let light_bg = Rgba {
        r: 242.0 / 255.0,
        g: 88.0 / 255.0,
        b: 27.0 / 255.0,
        a: 0.10,
    };
    let dark_surface = Rgba {
        r: 0x14 as f64 / 255.0,
        g: 0x14 as f64 / 255.0,
        b: 0x16 as f64 / 255.0,
        a: 1.0,
    };
    let dark_fg = Rgba {
        r: 0xf2 as f64 / 255.0,
        g: 0xa2 as f64 / 255.0,
        b: 0x7c as f64 / 255.0,
        a: 1.0,
    };
    let dark_bg = Rgba {
        r: 255.0 / 255.0,
        g: 106.0 / 255.0,
        b: 43.0 / 255.0,
        a: 0.14,
    };

    let builtin_entry = json!({
        "id": BUILTIN_THEME_ID,
        "name": "Kettu",
        "badges": [],
        "source": "builtin",
        "parts": [],
        "icons": false,
        "tweaked": false,
        "hasCss": false,
        "packageCss": false,
        "hasComponents": false,
        "componentsCount": 0,
        "componentProblemsCount": 0,
        "contrast": [],
        "contrastCount": 0,
        "editor": {
            "faces": [],
            "light": {
                "inline": inline_editor_state(
                    "#a8431c",
                    "rgb(242 88 27 / 10%)",
                    light_fg,
                    light_bg,
                    light_surface,
                ),
                "backgrounds": {},
            },
            "dark": {
                "inline": inline_editor_state(
                    "#f2a27c",
                    "rgb(255 106 43 / 14%)",
                    dark_fg,
                    dark_bg,
                    dark_surface,
                ),
                "backgrounds": {},
            },
        },
        "light": {},
        "dark": {},
        "pinned": null,
        "options": [],
    });

    let code_choices: Vec<Value> = CODE_CHOICES
        .iter()
        .map(|(value, label)| json!({ "value": value, "label": label }))
        .collect();

    json!({
        "generation": 1,
        "chosen": chosen,
        "mix": mix,
        "fallback": fallback,
        "pinned": null,
        "name": "Kettu",
        "installed": [builtin_entry],
        "codeChoices": code_choices,
        "failedCount": 0,
        "fonts": { "faces": [] },
        "sounds": {
            "approval": null,
            "turnEnded": null,
            "bot": null,
            "subtask": null,
            "error": null,
        },
        "light": empty_variant(),
        "dark": empty_variant(),
        "assetCount": 0,
        "unsupported": [],
    })
}
