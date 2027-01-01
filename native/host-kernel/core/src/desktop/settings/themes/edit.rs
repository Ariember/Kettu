//! Declarative single-field theme editor (`themeEdit`) and theme option
//! mutator (`themeOptions`), matching `native/desktop/preview/live-theme-edit.ts`
//! and `live-themes.ts`.

use std::path::Path;

use serde_json::{Map, Value};

use super::colors::{
    INLINE_CODE_PRESETS, ThemeMode, builtin_token_value, color_to_picker_hex, is_code_preset,
    parse_color, theme_contrast,
};
use super::store::{
    BUNDLED_PROSE_FONTS, LoadedThemeStore, THEME_BACKGROUND_FITS, Theme, ThemeBackgroundRegion,
    ThemeFonts, ThemeOption, ThemeOptionValue, ThemeTweak, save_tweak,
};

const MAX_COLOR_LEN: usize = 100;

fn effective_surface(theme: Option<&Theme>, mode: ThemeMode) -> String {
    theme
        .and_then(|t| t.variant(mode))
        .and_then(|v| v.colors.get("bg-app"))
        .cloned()
        .unwrap_or_else(|| {
            builtin_token_value(mode, "bg-app")
                .unwrap_or("#ffffff")
                .to_owned()
        })
}

fn custom_font_families(theme: Option<&Theme>) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(f) = theme.and_then(|t| t.fonts.as_ref()) {
        for face in &f.faces {
            if !out.contains(&face.family) {
                out.push(face.family.clone());
            }
        }
    }
    out
}

fn set_inline_code_colors(
    draft: &mut ThemeTweak,
    mode: ThemeMode,
    fg: Option<&str>,
    bg: Option<&str>,
    clear_all: bool,
) {
    if clear_all {
        if let Some(v) = match mode {
            ThemeMode::Light => draft.light.as_mut(),
            ThemeMode::Dark => draft.dark.as_mut(),
        } {
            v.colors.remove("code-inline");
            v.colors.remove("bg-code-inline");
        }
        return;
    }
    let variant = draft.variant_mut(mode);
    if let Some(fg_val) = fg {
        let trimmed = fg_val.trim();
        if trimmed.is_empty() {
            variant.colors.remove("code-inline");
        } else {
            variant
                .colors
                .insert("code-inline".into(), trimmed.to_owned());
        }
    }
    if let Some(bg_val) = bg {
        let trimmed = bg_val.trim();
        if trimmed.is_empty() {
            variant.colors.remove("bg-code-inline");
        } else {
            variant
                .colors
                .insert("bg-code-inline".into(), trimmed.to_owned());
        }
    }
}

/// Applies one declarative `themeEdit` field (`prose`, `code`, `inline`,
/// `inlineColors`, `inlineFg`, `inlineBg`, `fit`, `blur`, `overlayOpacity`,
/// `resetPicture`) and persists `theme-tweaks/<id>/tweak.json`.
pub(super) fn apply_theme_edit(
    profile: &Path,
    store: &mut LoadedThemeStore,
    id: &str,
    data: &Map<String, Value>,
) -> Result<(), &'static str> {
    let base = store.theme_by_id(id).map(|i| i.theme.clone());
    let effective = store.effective_theme(id, true);
    let mut draft = store
        .tweaks
        .get(id)
        .map(|t| t.tweak.clone())
        .unwrap_or_else(ThemeTweak::empty);

    let field = data
        .get("field")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    let value = data.get("value").ok_or("invalid_request")?;

    if field == "prose" {
        if data.contains_key("mode") || data.contains_key("region") {
            return Err("invalid_request");
        }
        if value.is_null() {
            if let Some(fonts) = draft.fonts.as_mut() {
                fonts.prose = None;
            }
        } else {
            let prose = value.as_str().ok_or("invalid_request")?;
            let families = custom_font_families(effective.as_ref());
            if !BUNDLED_PROSE_FONTS.contains(&prose) && !families.iter().any(|f| f == prose) {
                return Err("invalid_request");
            }
            draft.fonts.get_or_insert_with(ThemeFonts::default).prose = Some(prose.to_owned());
        }
        return save_tweak(profile, store, id, draft);
    }

    let mode = data
        .get("mode")
        .and_then(Value::as_str)
        .and_then(ThemeMode::parse)
        .ok_or("invalid_request")?;
    if let Some(pinned) = base.as_ref().and_then(Theme::pinned_mode)
        && pinned != mode
    {
        return Err("invalid_request");
    }

    match field {
        "code" => {
            if data.contains_key("region") {
                return Err("invalid_request");
            }
            let variant = draft.variant_mut(mode);
            if value.is_null() {
                variant.code = None;
            } else {
                let code = value.as_str().ok_or("invalid_request")?;
                if !is_code_preset(code) {
                    return Err("invalid_request");
                }
                variant.code = Some(Some(code.to_owned()));
            }
        }
        "inline" => {
            if data.contains_key("region") {
                return Err("invalid_request");
            }
            if value.is_null() {
                set_inline_code_colors(&mut draft, mode, None, None, true);
            } else {
                let preset_id = value.as_str().ok_or("invalid_request")?;
                let preset = INLINE_CODE_PRESETS
                    .iter()
                    .find(|p| p.id == preset_id)
                    .ok_or("invalid_request")?;
                let (fg, bg) = preset.pair(mode);
                set_inline_code_colors(&mut draft, mode, Some(fg), Some(bg), false);
            }
        }
        "inlineColors" => {
            if data.contains_key("region") {
                return Err("invalid_request");
            }
            let obj = value.as_object().ok_or("invalid_request")?;
            if obj.len() != 2 {
                return Err("invalid_request");
            }
            let fg = obj
                .get("fg")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            let bg = obj
                .get("bg")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if fg.len() > MAX_COLOR_LEN
                || bg.len() > MAX_COLOR_LEN
                || parse_color(fg).is_none()
                || parse_color(bg).is_none()
            {
                return Err("invalid_request");
            }
            set_inline_code_colors(&mut draft, mode, Some(fg), Some(bg), false);
        }
        "inlineFg" | "inlineBg" => {
            if data.contains_key("region") {
                return Err("invalid_request");
            }
            let color = value.as_str().ok_or("invalid_request")?;
            if color.len() > MAX_COLOR_LEN || parse_color(color).is_none() {
                return Err("invalid_request");
            }
            if field == "inlineFg" {
                set_inline_code_colors(&mut draft, mode, Some(color), None, false);
            } else {
                set_inline_code_colors(&mut draft, mode, None, Some(color), false);
            }
        }
        "darken" => {
            if !value.is_null() {
                return Err("invalid_request");
            }
            let filter_region = match data.get("region") {
                None => None,
                Some(v) => Some(
                    v.as_str()
                        .and_then(ThemeBackgroundRegion::parse)
                        .ok_or("invalid_request")?,
                ),
            };
            let issues: Vec<_> = theme_contrast(effective.as_ref())
                .into_iter()
                .filter(|i| i.mode == mode)
                .collect();
            if issues.is_empty() {
                return Err("invalid_request");
            }
            let layers = effective
                .as_ref()
                .and_then(|t| t.resolve_backgrounds(mode))
                .ok_or("invalid_request")?;
            let surface = effective_surface(effective.as_ref(), mode);
            let default_overlay = if parse_color(&surface).is_some() {
                surface.clone()
            } else {
                color_to_picker_hex(&surface, "#ffffff")
            };
            let variant = draft.variant_mut(mode);
            let mut applied = 0usize;
            for region in ThemeBackgroundRegion::ALL {
                if filter_region.is_some_and(|r| r != region) {
                    continue;
                }
                let Some(layer) = layers.get(&region) else {
                    continue;
                };
                let cur_opacity = if layer.overlay.is_some() {
                    layer.overlay_opacity.unwrap_or(0.5)
                } else {
                    0.0
                };
                let next_opacity = ((cur_opacity + 0.2).max(0.6)).min(0.92);
                if next_opacity <= cur_opacity + f64::EPSILON {
                    continue;
                }
                let overlay = layer
                    .overlay
                    .as_deref()
                    .filter(|o| parse_color(o).is_some())
                    .map(str::to_owned)
                    .unwrap_or_else(|| default_overlay.clone());
                let mut patch = variant
                    .backgrounds
                    .get(&region)
                    .and_then(|opt| opt.clone())
                    .unwrap_or_default();
                if patch.src.is_none() {
                    patch.src = Some(layer.src.clone());
                }
                patch.overlay = Some(Some(overlay));
                patch.overlay_opacity = Some((next_opacity * 100.0).round() / 100.0);
                variant.backgrounds.insert(region, Some(patch));
                applied += 1;
            }
            if applied == 0 {
                return Err("invalid_request");
            }
        }
        "resetPicture" => {
            let region = data
                .get("region")
                .and_then(Value::as_str)
                .and_then(ThemeBackgroundRegion::parse)
                .ok_or("invalid_request")?;
            if !value.is_null() {
                return Err("invalid_request");
            }
            if let Some(v) = match mode {
                ThemeMode::Light => draft.light.as_mut(),
                ThemeMode::Dark => draft.dark.as_mut(),
            } {
                v.backgrounds.remove(&region);
            }
            draft.backgrounds.remove(&region);
        }
        "fit" | "blur" | "overlayOpacity" => {
            let region = data
                .get("region")
                .and_then(Value::as_str)
                .and_then(ThemeBackgroundRegion::parse)
                .ok_or("invalid_request")?;
            let current = effective
                .as_ref()
                .and_then(|t| t.resolve_backgrounds(mode))
                .and_then(|bgs| bgs.get(&region).cloned())
                .ok_or("invalid_request")?;

            let surface = effective_surface(effective.as_ref(), mode);
            let overlay = current
                .overlay
                .as_deref()
                .filter(|o| parse_color(o).is_some())
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    if parse_color(&surface).is_some() {
                        surface.clone()
                    } else {
                        color_to_picker_hex(&surface, "#ffffff")
                    }
                });

            let variant = draft.variant_mut(mode);
            let mut patch = variant
                .backgrounds
                .get(&region)
                .and_then(|opt| opt.clone())
                .unwrap_or_default();
            if patch.src.is_none() {
                patch.src = Some(current.src);
            }
            match field {
                "fit" => {
                    let fit = value.as_str().ok_or("invalid_request")?;
                    if !THEME_BACKGROUND_FITS.contains(&fit) {
                        return Err("invalid_request");
                    }
                    patch.fit = Some(fit.to_owned());
                }
                "blur" => {
                    let blur = value.as_f64().ok_or("invalid_request")?;
                    if !blur.is_finite() || !(0.0..=64.0).contains(&blur) {
                        return Err("invalid_request");
                    }
                    patch.blur = Some(blur);
                }
                "overlayOpacity" => {
                    let op = value.as_f64().ok_or("invalid_request")?;
                    if !op.is_finite() || !(0.0..=1.0).contains(&op) {
                        return Err("invalid_request");
                    }
                    patch.overlay = Some(Some(overlay));
                    patch.overlay_opacity = Some(op);
                }
                _ => return Err("invalid_request"),
            }
            variant.backgrounds.insert(region, Some(patch));
        }
        _ => return Err("invalid_request"),
    }

    save_tweak(profile, store, id, draft)
}

/// Applies one declarative `themeOptions` update and persists
/// `theme-tweaks/<id>/tweak.json`.
pub(super) fn apply_theme_option(
    profile: &Path,
    store: &mut LoadedThemeStore,
    id: &str,
    data: &Map<String, Value>,
) -> Result<(), &'static str> {
    let option_id = data
        .get("option")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    let raw_val = data.get("value").ok_or("invalid_request")?;

    let option = store
        .theme_by_id(id)
        .and_then(|item| item.theme.options.iter().find(|o| o.id() == option_id))
        .cloned()
        .ok_or("invalid_request")?;

    let mut draft = store
        .tweaks
        .get(id)
        .map(|t| t.tweak.clone())
        .unwrap_or_else(ThemeTweak::empty);

    match option {
        ThemeOption::Toggle { default, .. } => {
            let val = raw_val.as_bool().ok_or("invalid_request")?;
            if val == default {
                draft.options.remove(option_id);
            } else {
                draft
                    .options
                    .insert(option_id.to_owned(), ThemeOptionValue::Bool(val));
            }
        }
        ThemeOption::Range {
            default, min, max, ..
        } => {
            let val = raw_val.as_f64().ok_or("invalid_request")?;
            if !val.is_finite() || val < min || val > max {
                return Err("invalid_request");
            }
            if val == default {
                draft.options.remove(option_id);
            } else {
                draft
                    .options
                    .insert(option_id.to_owned(), ThemeOptionValue::Number(val));
            }
        }
        ThemeOption::Choice {
            default, choices, ..
        } => {
            let val = raw_val.as_str().ok_or("invalid_request")?;
            if !choices.iter().any(|c| c.value == val) {
                return Err("invalid_request");
            }
            if val == default {
                draft.options.remove(option_id);
            } else {
                draft
                    .options
                    .insert(option_id.to_owned(), ThemeOptionValue::Text(val.to_owned()));
            }
        }
    }

    save_tweak(profile, store, id, draft)
}
