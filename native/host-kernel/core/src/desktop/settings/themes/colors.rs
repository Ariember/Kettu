//! Theme color parsing, WCAG contrast checks, built-in token palettes, and
//! Shiki/TextMate syntax color projection for local desktop themes.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{Value, json};

use super::store::{
    Theme, ThemeBackground, ThemeBackgroundRegion, ThemeBackgrounds, ThemeWindowStyle,
};

pub(super) const MIN_CONTRAST_AA: f64 = 4.5;
const MAX_COLOR_LEN: usize = 100;
const MAX_GRADIENT_LEN: usize = 512;
const MAX_SHADOW_LEN: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum ThemeMode {
    Light,
    Dark,
}

impl ThemeMode {
    pub(super) const ALL: [ThemeMode; 2] = [ThemeMode::Light, ThemeMode::Dark];

    pub(super) fn as_str(self) -> &'static str {
        match self {
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
        }
    }

    pub(super) fn parse(s: &str) -> Option<Self> {
        match s {
            "light" => Some(ThemeMode::Light),
            "dark" => Some(ThemeMode::Dark),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Rgba {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

pub(super) const WHITE: Rgba = Rgba {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 1.0,
};
pub(super) const BLACK: Rgba = Rgba {
    r: 0.0,
    g: 0.0,
    b: 0.0,
    a: 1.0,
};

pub(super) fn default_code_block_bg(mode: ThemeMode) -> Rgba {
    match mode {
        ThemeMode::Light => Rgba {
            r: 245.0 / 255.0,
            g: 245.0 / 255.0,
            b: 247.0 / 255.0,
            a: 1.0,
        },
        ThemeMode::Dark => Rgba {
            r: 27.0 / 255.0,
            g: 27.0 / 255.0,
            b: 31.0 / 255.0,
            a: 1.0,
        },
    }
}

fn clamp01(v: f64) -> f64 {
    v.clamp(0.0, 1.0)
}

fn clamp_range(v: f64, min: f64, max: f64) -> f64 {
    v.clamp(min, max)
}

pub(super) fn composite_over(fg: Rgba, under: Rgba) -> Rgba {
    let a = fg.a;
    Rgba {
        r: fg.r * a + under.r * (1.0 - a),
        g: fg.g * a + under.g * (1.0 - a),
        b: fg.b * a + under.b * (1.0 - a),
        a: 1.0,
    }
}

fn srgb_to_linear(c: f64) -> f64 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f64) -> f64 {
    let clamped = clamp01(c);
    if clamped <= 0.0031308 {
        12.92 * clamped
    } else {
        1.055 * clamped.powf(1.0 / 2.4) - 0.055
    }
}

pub(super) fn relative_luminance(c: Rgba) -> f64 {
    0.2126 * srgb_to_linear(c.r) + 0.7152 * srgb_to_linear(c.g) + 0.0722 * srgb_to_linear(c.b)
}

pub(super) fn contrast_ratio(fg: Rgba, bg: Rgba) -> f64 {
    let under = Rgba { a: 1.0, ..bg };
    let eff_fg = composite_over(fg, under);
    let la = relative_luminance(eff_fg);
    let lb = relative_luminance(under);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

pub(super) fn to_hex_over(color: Rgba, under: Rgba) -> String {
    let blended = composite_over(color, Rgba { a: 1.0, ..under });
    let r = (clamp01(blended.r) * 255.0).round() as u8;
    let g = (clamp01(blended.g) * 255.0).round() as u8;
    let b = (clamp01(blended.b) * 255.0).round() as u8;
    format!("#{r:02x}{g:02x}{b:02x}")
}

pub(super) fn packed_rgba(c: Rgba) -> u32 {
    let r = (clamp01(c.r) * 255.0).round() as u32;
    let g = (clamp01(c.g) * 255.0).round() as u32;
    let b = (clamp01(c.b) * 255.0).round() as u32;
    let a = (clamp01(c.a) * 255.0).round() as u32;
    (r << 24) | (g << 16) | (b << 8) | a
}

fn from_oklab(l: f64, a: f64, b: f64, alpha: f64) -> Rgba {
    let l_ = (l + 0.3963377774 * a + 0.2158037573 * b).powi(3);
    let m_ = (l - 0.1055613458 * a - 0.0638541728 * b).powi(3);
    let s_ = (l - 0.0894841775 * a - 1.291485548 * b).powi(3);
    Rgba {
        r: clamp01(linear_to_srgb(
            4.0767416621 * l_ - 3.3077115913 * m_ + 0.2309699292 * s_,
        )),
        g: clamp01(linear_to_srgb(
            -1.2684380046 * l_ + 2.6097574011 * m_ - 0.3413193965 * s_,
        )),
        b: clamp01(linear_to_srgb(
            -0.0041960863 * l_ - 0.7034186147 * m_ + 1.707614701 * s_,
        )),
        a: clamp01(alpha),
    }
}

fn rgb_to_oklch(color: Rgba) -> (f64, f64, f64) {
    let r = srgb_to_linear(color.r);
    let g = srgb_to_linear(color.g);
    let b = srgb_to_linear(color.b);
    let l_ = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
    let m_ = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
    let s_ = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
    let l = 0.2104542553 * l_ + 0.793617785 * m_ - 0.0040720468 * s_;
    let a = 1.9779984951 * l_ - 2.428592205 * m_ + 0.4505937099 * s_;
    let b_ = 0.0259040371 * l_ + 0.7827717662 * m_ - 0.808675766 * s_;
    let c = a.hypot(b_);
    let h = if c < 1e-7 { 0.0 } else { b_.atan2(a) };
    (l, c, h)
}

fn oklch_to_rgb(l: f64, c: f64, h: f64, alpha: f64) -> Rgba {
    from_oklab(l, c * h.cos(), c * h.sin(), alpha)
}

pub(super) fn lift_color_contrast(fg: Rgba, bg: Rgba, min_ratio: f64) -> Rgba {
    let opaque_bg = Rgba { a: 1.0, ..bg };
    if contrast_ratio(fg, opaque_bg) >= min_ratio {
        return fg;
    }
    let (start_l, start_c, h) = rgb_to_oklch(fg);
    let darken = contrast_ratio(BLACK, opaque_bg) >= contrast_ratio(WHITE, opaque_bg);
    let sample_at = |t: f64| -> Rgba {
        let l = if darken {
            start_l * (1.0 - t)
        } else {
            start_l + (1.0 - start_l) * t
        };
        let chroma_scale = if t > 0.7 {
            (1.0 - ((t - 0.7) / 0.3).powi(2)).max(0.0)
        } else {
            1.0
        };
        let c = oklch_to_rgb(l, start_c * chroma_scale, h, 1.0);
        Rgba {
            r: (clamp01(c.r) * 255.0).round() / 255.0,
            g: (clamp01(c.g) * 255.0).round() / 255.0,
            b: (clamp01(c.b) * 255.0).round() / 255.0,
            a: 1.0,
        }
    };
    if contrast_ratio(sample_at(1.0), opaque_bg) < min_ratio {
        return if darken { BLACK } else { WHITE };
    }
    let mut lo = 0.0;
    let mut hi = 1.0;
    for _ in 0..20 {
        let mid = (lo + hi) * 0.5;
        if contrast_ratio(sample_at(mid), opaque_bg) >= min_ratio {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    sample_at(hi)
}

fn from_hsl(h: f64, s: f64, l: f64, alpha: f64) -> Rgba {
    let channel = |n: f64| -> f64 {
        let k = (n + h / 30.0) % 12.0;
        l - s * l.min(1.0 - l) * (k - 3.0).min(9.0 - k).min(1.0).max(-1.0)
    };
    Rgba {
        r: clamp01(channel(0.0)),
        g: clamp01(channel(8.0)),
        b: clamp01(channel(4.0)),
        a: clamp01(alpha),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CssUnit {
    None,
    Percent,
    Deg,
    Rad,
    Grad,
    Turn,
}

fn parse_css_component(part: &str) -> Option<(f64, CssUnit)> {
    if part == "none" {
        return Some((0.0, CssUnit::None));
    }
    let bytes = part.as_bytes();
    let mut i = 0;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    let mut saw_digit = false;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        saw_digit = true;
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            saw_digit = true;
            i += 1;
        }
    }
    if !saw_digit {
        return None;
    }
    if i < bytes.len() && bytes[i] == b'e' {
        let exp_start = i;
        i += 1;
        if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
            i += 1;
        }
        let digit_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == digit_start {
            i = exp_start;
        }
    }
    let num: f64 = part[..i].parse().ok()?;
    if !num.is_finite() {
        return None;
    }
    let unit = match &part[i..] {
        "" => CssUnit::None,
        "%" => CssUnit::Percent,
        "deg" => CssUnit::Deg,
        "rad" => CssUnit::Rad,
        "grad" => CssUnit::Grad,
        "turn" => CssUnit::Turn,
        _ => return None,
    };
    Some((num, unit))
}

fn css_amount(part: (f64, CssUnit), range: f64) -> Option<f64> {
    match part.1 {
        CssUnit::Percent => Some((part.0 / 100.0) * range),
        CssUnit::None => Some(part.0),
        _ => None,
    }
}

fn css_hue(part: (f64, CssUnit)) -> Option<f64> {
    let factor = match part.1 {
        CssUnit::None | CssUnit::Deg => 1.0,
        CssUnit::Rad => 180.0 / std::f64::consts::PI,
        CssUnit::Grad => 0.9,
        CssUnit::Turn => 360.0,
        CssUnit::Percent => return None,
    };
    Some((((part.0 * factor) % 360.0) + 360.0) % 360.0)
}

/// Parses a safe CSS color (`#hex`, `rgb()`, `rgba()`, `hsl()`, `hsla()`, `oklch()`, `oklab()`,
/// or `transparent`), matching `src/shared/themes.ts::parseColor`.
pub(super) fn parse_color(value: &str) -> Option<Rgba> {
    let source = value.trim().to_ascii_lowercase();
    if source == "transparent" {
        return Some(Rgba {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        });
    }
    if let Some(hex) = source.strip_prefix('#') {
        if !matches!(hex.len(), 3 | 4 | 6 | 8) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let full: String = if hex.len() <= 4 {
            hex.chars().flat_map(|c| [c, c]).collect()
        } else {
            hex.to_owned()
        };
        let byte = |i: usize| -> Option<f64> {
            u8::from_str_radix(&full[i..i + 2], 16)
                .ok()
                .map(|v| v as f64 / 255.0)
        };
        return Some(Rgba {
            r: byte(0)?,
            g: byte(2)?,
            b: byte(4)?,
            a: if full.len() == 8 { byte(6)? } else { 1.0 },
        });
    }

    let open = source.find('(')?;
    if !source.ends_with(')') {
        return None;
    }
    let name = &source[..open];
    if !matches!(name, "rgb" | "rgba" | "hsl" | "hsla" | "oklch" | "oklab") {
        return None;
    }
    let args = &source[open + 1..source.len() - 1];
    if !args.bytes().all(|b| {
        b.is_ascii_digit()
            || b.is_ascii_lowercase()
            || b.is_ascii_whitespace()
            || matches!(b, b'.' | b'%' | b'+' | b'-' | b',' | b'/')
    }) {
        return None;
    }

    let (parts, alpha_part): (Vec<&str>, Option<&str>) = if args.contains(',') {
        if args.contains('/') {
            return None;
        }
        let mut p: Vec<&str> = args.split(',').map(str::trim).collect();
        let a = if p.len() == 4 { p.pop() } else { None };
        (p, a)
    } else {
        let mut slash = args.split('/');
        let main = slash.next()?;
        let alpha = slash.next().map(str::trim);
        if slash.next().is_some() {
            return None;
        }
        (main.split_whitespace().collect(), alpha)
    };

    if parts.len() != 3 || parts.iter().any(|p| p.is_empty()) {
        return None;
    }
    let x = parse_css_component(parts[0])?;
    let y = parse_css_component(parts[1])?;
    let z = parse_css_component(parts[2])?;
    let alpha = match alpha_part {
        None => 1.0,
        Some(a) => css_amount(parse_css_component(a)?, 1.0)?,
    };

    match name {
        "rgb" | "rgba" => {
            let r = css_amount(x, 255.0)?;
            let g = css_amount(y, 255.0)?;
            let b = css_amount(z, 255.0)?;
            Some(Rgba {
                r: clamp01(r / 255.0),
                g: clamp01(g / 255.0),
                b: clamp01(b / 255.0),
                a: clamp01(alpha),
            })
        }
        "hsl" | "hsla" => {
            let h = css_hue(x)?;
            let s = if y.1 == CssUnit::None {
                y.0 / 100.0
            } else {
                css_amount(y, 1.0)?
            };
            let l = if z.1 == CssUnit::None {
                z.0 / 100.0
            } else {
                css_amount(z, 1.0)?
            };
            Some(from_hsl(h, clamp01(s), clamp01(l), alpha))
        }
        "oklch" => {
            let l = css_amount(x, 1.0)?;
            let c = css_amount(y, 0.4)?;
            let h = css_hue(z)?;
            let rad = h * std::f64::consts::PI / 180.0;
            Some(from_oklab(l, c * rad.cos(), c * rad.sin(), alpha))
        }
        "oklab" => {
            let l = css_amount(x, 1.0)?;
            let a = css_amount(y, 0.4)?;
            let b = css_amount(z, 0.4)?;
            Some(from_oklab(l, a, b, alpha))
        }
        _ => None,
    }
}

pub(super) fn split_top_level_commas(input: &str) -> Option<Vec<&str>> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, ch) in input.char_indices() {
        match ch {
            '(' => {
                depth += 1;
                if depth > 1 {
                    return None;
                }
            }
            ')' => {
                if depth == 0 {
                    return None;
                }
                depth -= 1;
            }
            ',' if depth == 0 => {
                parts.push(input[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    if depth != 0 {
        return None;
    }
    parts.push(input[start..].trim());
    Some(parts)
}

pub(super) fn split_top_level_spaces(input: &str) -> Option<Vec<&str>> {
    let mut tokens = Vec::new();
    let mut depth = 0usize;
    let mut start: Option<usize> = None;
    for (i, ch) in input.char_indices() {
        match ch {
            '(' => {
                if start.is_none() {
                    start = Some(i);
                }
                depth += 1;
                if depth > 1 {
                    return None;
                }
            }
            ')' => {
                if depth == 0 {
                    return None;
                }
                depth -= 1;
            }
            c if c.is_whitespace() && depth == 0 => {
                if let Some(s) = start.take() {
                    tokens.push(&input[s..i]);
                }
            }
            _ => {
                if start.is_none() {
                    start = Some(i);
                }
            }
        }
    }
    if depth != 0 {
        return None;
    }
    if let Some(s) = start {
        tokens.push(&input[s..]);
    }
    Some(tokens)
}

fn is_number_with_suffix(token: &str, suffixes: &[&str]) -> bool {
    let lower = token.to_ascii_lowercase();
    for suffix in suffixes {
        if let Some(num) = lower.strip_suffix(suffix)
            && !num.is_empty()
            && parse_plain_decimal(num).is_some()
        {
            return true;
        }
    }
    false
}

fn parse_plain_decimal(s: &str) -> Option<f64> {
    let bytes = s.as_bytes();
    let mut i = 0;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    let mut digits = false;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        digits = true;
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            digits = true;
            i += 1;
        }
    }
    if !digits || i != bytes.len() {
        return None;
    }
    let n: f64 = s.parse().ok()?;
    n.is_finite().then_some(n)
}

fn is_angle_token(tok: &str) -> bool {
    is_number_with_suffix(tok, &["deg", "rad", "grad", "turn"])
}

fn is_stop_pos_linear(tok: &str) -> bool {
    tok == "0" || is_number_with_suffix(tok, &["%", "px"])
}

fn is_stop_pos_conic(tok: &str) -> bool {
    tok == "0" || is_number_with_suffix(tok, &["%", "deg", "rad", "grad", "turn"])
}

fn is_valid_at_position(tokens: &[&str]) -> bool {
    if tokens.is_empty() || tokens.len() > 2 {
        return false;
    }
    tokens.iter().all(|tok| {
        matches!(*tok, "left" | "center" | "right" | "top" | "bottom") || is_stop_pos_linear(tok)
    })
}

fn is_valid_gradient_lead(kind: &str, raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    let Some(tokens) = split_top_level_spaces(&lower) else {
        return false;
    };
    if tokens.is_empty() {
        return false;
    }
    match kind {
        "linear" => {
            if tokens.len() == 1 {
                return tokens[0] == "0" || is_angle_token(tokens[0]);
            }
            if tokens[0] != "to" || tokens.len() > 3 {
                return false;
            }
            let horiz = |s: &str| matches!(s, "left" | "right");
            let vert = |s: &str| matches!(s, "top" | "bottom");
            if tokens.len() == 2 {
                horiz(tokens[1]) || vert(tokens[1])
            } else {
                (horiz(tokens[1]) && vert(tokens[2])) || (vert(tokens[1]) && horiz(tokens[2]))
            }
        }
        "radial" => {
            let at_idx = tokens.iter().position(|t| *t == "at");
            let head = match at_idx {
                Some(idx) => {
                    if !is_valid_at_position(&tokens[idx + 1..]) {
                        return false;
                    }
                    &tokens[..idx]
                }
                None => &tokens[..],
            };
            if head.is_empty() {
                return at_idx == Some(0);
            }
            if head.len() > 2 {
                return false;
            }
            let mut saw_shape = false;
            let mut saw_extent = false;
            for tok in head {
                if matches!(*tok, "circle" | "ellipse") && !saw_shape {
                    saw_shape = true;
                } else if matches!(
                    *tok,
                    "closest-side" | "closest-corner" | "farthest-side" | "farthest-corner"
                ) && !saw_extent
                {
                    saw_extent = true;
                } else {
                    return false;
                }
            }
            true
        }
        "conic" => {
            let mut i = 0;
            if tokens.get(i) == Some(&"from") {
                i += 1;
                let Some(tok) = tokens.get(i) else {
                    return false;
                };
                if *tok != "0" && !is_angle_token(tok) {
                    return false;
                }
                i += 1;
            }
            if tokens.get(i) == Some(&"at") {
                return is_valid_at_position(&tokens[i + 1..]);
            }
            i > 0 && i == tokens.len()
        }
        _ => false,
    }
}

fn parse_gradient_stop(raw: &str, conic: bool) -> Option<Rgba> {
    let tokens = split_top_level_spaces(raw)?;
    if tokens.is_empty() || tokens.len() > 3 {
        return None;
    }
    let color = parse_color(tokens[0])?;
    for tok in &tokens[1..] {
        let ok = if conic {
            is_stop_pos_conic(tok)
        } else {
            is_stop_pos_linear(tok)
        };
        if !ok {
            return None;
        }
    }
    Some(color)
}

fn has_forbidden_css_expr(trimmed: &str) -> bool {
    if trimmed.contains(';')
        || trimmed.contains('{')
        || trimmed.contains('}')
        || trimmed.contains('\\')
        || trimmed.contains("/*")
    {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    for needle in ["url", "var"] {
        let mut rest = lower.as_str();
        while let Some(pos) = rest.find(needle) {
            let after = &rest[pos + needle.len()..];
            if after.trim_start().starts_with('(') {
                return true;
            }
            rest = after;
        }
    }
    false
}

/// Validates a safe CSS gradient (`linear-gradient`, `radial-gradient`, `conic-gradient` and
/// their `repeating-*` forms) and returns its first stop color as fallback.
pub(super) fn parse_gradient_fallback(value: &str) -> Option<Rgba> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_GRADIENT_LEN || has_forbidden_css_expr(trimmed) {
        return None;
    }
    let open = trimmed.find('(')?;
    if !trimmed.ends_with(')') {
        return None;
    }
    let func = trimmed[..open].to_ascii_lowercase();
    let kind = match func.as_str() {
        "linear-gradient" | "repeating-linear-gradient" => "linear",
        "radial-gradient" | "repeating-radial-gradient" => "radial",
        "conic-gradient" | "repeating-conic-gradient" => "conic",
        _ => return None,
    };
    let inner = &trimmed[open + 1..trimmed.len() - 1];
    let args = split_top_level_commas(inner)?;
    if args.len() < 2 || args.iter().any(|p| p.is_empty()) {
        return None;
    }
    let conic = kind == "conic";
    let start_index = if parse_gradient_stop(args[0], conic).is_some() {
        0
    } else if is_valid_gradient_lead(kind, args[0]) {
        1
    } else {
        return None;
    };
    let stops = &args[start_index..];
    if stops.len() < 2 {
        return None;
    }
    let mut first = None;
    for stop in stops {
        let color = parse_gradient_stop(stop, conic)?;
        if first.is_none() {
            first = Some(color);
        }
    }
    first
}

pub(super) fn parse_length_px_str(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed == "0" {
        return Some(0.0);
    }
    let lower = trimmed.to_ascii_lowercase();
    let num = lower.strip_suffix("px")?;
    parse_plain_decimal(num)
}

pub(super) fn parse_length_px_value(value: &Value) -> Option<f64> {
    if let Some(n) = value.as_f64() {
        return n.is_finite().then_some(n);
    }
    parse_length_px_str(value.as_str()?)
}

fn format_num(n: f64) -> String {
    if n == 0.0 {
        return "0".to_owned();
    }
    let rounded = n.round();
    if (n - rounded).abs() < 1e-9 {
        format!("{}", rounded as i64)
    } else {
        format!("{n}")
    }
}

fn format_shadow_layer(
    x: f64,
    y: f64,
    blur: f64,
    spread: Option<f64>,
    color: &str,
    inset: bool,
) -> String {
    let mut parts = Vec::with_capacity(6);
    if inset {
        parts.push("inset".to_owned());
    }
    parts.push(format!("{}px", format_num(clamp_range(x, -64.0, 64.0))));
    parts.push(format!("{}px", format_num(clamp_range(y, -64.0, 64.0))));
    parts.push(format!("{}px", format_num(clamp_range(blur, 0.0, 128.0))));
    if let Some(sp) = spread {
        parts.push(format!("{}px", format_num(clamp_range(sp, -64.0, 64.0))));
    }
    parts.push(color.trim().to_owned());
    parts.join(" ")
}

fn parse_shadow_object(raw: &Value) -> Option<String> {
    let obj = raw.as_object()?;
    let x = parse_length_px_value(obj.get("x")?)?;
    let y = parse_length_px_value(obj.get("y")?)?;
    let blur = parse_length_px_value(obj.get("blur")?)?;
    let spread = match obj.get("spread") {
        Some(v) => Some(parse_length_px_value(v)?),
        None => None,
    };
    let color = obj.get("color")?.as_str()?;
    if color.len() > MAX_COLOR_LEN || parse_color(color).is_none() {
        return None;
    }
    let inset = match obj.get("inset") {
        Some(v) => v.as_bool()?,
        None => false,
    };
    Some(format_shadow_layer(x, y, blur, spread, color, inset))
}

fn parse_shadow_string_layer(layer: &str) -> Option<String> {
    let tokens = split_top_level_spaces(layer)?;
    if tokens.len() < 3 || tokens.len() > 6 {
        return None;
    }
    let mut inset = false;
    let mut lengths = Vec::with_capacity(4);
    let mut color: Option<&str> = None;
    for tok in tokens {
        if tok.eq_ignore_ascii_case("inset") {
            if inset {
                return None;
            }
            inset = true;
            continue;
        }
        if let Some(px) = parse_length_px_str(tok) {
            if lengths.len() >= 4 {
                return None;
            }
            lengths.push(px);
            continue;
        }
        if color.is_none() && tok.len() <= MAX_COLOR_LEN && parse_color(tok).is_some() {
            color = Some(tok);
            continue;
        }
        return None;
    }
    if lengths.len() < 2 {
        return None;
    }
    let color = color?;
    let x = lengths[0];
    let y = lengths[1];
    let blur = lengths.get(2).copied().unwrap_or(0.0);
    let spread = lengths.get(3).copied();
    Some(format_shadow_layer(x, y, blur, spread, color, inset))
}

pub(super) fn parse_theme_shadow(value: &Value) -> Option<String> {
    if let Some(s) = value.as_str() {
        let trimmed = s.trim();
        if trimmed.is_empty() || trimmed.len() > MAX_SHADOW_LEN {
            return None;
        }
        if trimmed.eq_ignore_ascii_case("none") {
            return Some("none".to_owned());
        }
        if has_forbidden_css_expr(trimmed) {
            return None;
        }
        let layers = split_top_level_commas(trimmed)?;
        if layers.is_empty() || layers.len() > 4 {
            return None;
        }
        let mut out = Vec::with_capacity(layers.len());
        for layer in layers {
            out.push(parse_shadow_string_layer(layer)?);
        }
        return Some(out.join(", "));
    }
    if let Some(arr) = value.as_array() {
        if arr.is_empty() || arr.len() > 4 {
            return None;
        }
        let mut out = Vec::with_capacity(arr.len());
        for item in arr {
            out.push(parse_shadow_object(item)?);
        }
        return Some(out.join(", "));
    }
    parse_shadow_object(value)
}

/// Every theme color token in `src/shared/themes.ts::THEME_TOKENS` with its
/// built-in `(token, light, dark)` values resolved from `native/desktop/assets/tokens.css`.
pub(super) const BUILTIN_TOKENS: &[(&str, &str, &str)] = &[
    ("bg-app", "#ffffff", "#141416"),
    ("bg-sidebar", "#f8f8f8", "#0e0e10"),
    ("bg-surface", "#ffffff", "#212124"),
    ("bg-subtle", "#f4f4f5", "#2a2a2d"),
    (
        "bg-code-inline",
        "rgb(242 88 27 / 10%)",
        "rgb(255 106 43 / 14%)",
    ),
    ("bg-code-block", "#f5f5f7", "#1b1b1f"),
    ("bg-hover", "rgb(0 0 0 / 4%)", "rgb(255 255 255 / 6%)"),
    ("bg-selected", "rgb(0 0 0 / 6%)", "rgb(255 255 255 / 8%)"),
    ("bg-raised", "#ffffff", "#2a2a2d"),
    ("queue-back", "#edf0f3", "#141920"),
    (
        "border-default",
        "rgb(0 0 0 / 10%)",
        "rgb(255 255 255 / 12%)",
    ),
    ("border-subtle", "rgb(0 0 0 / 6%)", "rgb(255 255 255 / 8%)"),
    (
        "border-strong",
        "rgb(0 0 0 / 16%)",
        "rgb(255 255 255 / 18%)",
    ),
    ("text-primary", "#383838", "#d0d0d0"),
    ("text-secondary", "#5c5c5c", "#ababad"),
    ("text-tertiary", "#686868", "#98989b"),
    ("text-placeholder", "#686868", "#98989b"),
    ("text-disabled", "#949494", "#6e6e72"),
    ("icon-default", "#636363", "#a5a5a7"),
    ("attention", "#c2410c", "#fb8a55"),
    ("attention-dot", "#fa5615", "#fa6e28"),
    ("danger", "#ac3b2d", "#ea8a7d"),
    ("success", "#2e7550", "#6fbf8f"),
    ("merged", "#6f4c8e", "#b798d4"),
    ("info", "#48525f", "#aeb6c1"),
    ("warning", "#936600", "#d9b463"),
    ("link", "#10161e", "#e8ecf1"),
    ("link-hover", "#10161e", "#e8ecf1"),
    ("danger-tint", "#faf3f2", "#28282f"),
    ("danger-border", "#f0dcd9", "#413539"),
    ("success-tint", "#eaf1ed", "#1e2a2d"),
    ("info-tint", "#f4f5f5", "#252b33"),
    ("warning-tint", "#f9f6f0", "#272b2d"),
    ("info-tint-hover", "#edeeef", "#2b3139"),
    ("focus", "#0060e2", "#5b9aff"),
    ("selection", "rgb(242 88 27 / 18%)", "rgb(255 106 43 / 24%)"),
    ("edit-ring", "#f2581b", "#ff6a2b"),
    (
        "edit-selection",
        "rgb(242 88 27 / 18%)",
        "rgb(255 106 43 / 24%)",
    ),
    (
        "primary-from",
        "rgb(0 96 226 / 9%)",
        "rgb(91 154 255 / 16%)",
    ),
    ("primary-to", "rgb(0 96 226 / 9%)", "rgb(91 154 255 / 16%)"),
    (
        "primary-hover-from",
        "rgb(0 96 226 / 14%)",
        "rgb(91 154 255 / 23%)",
    ),
    (
        "primary-hover-to",
        "rgb(0 96 226 / 14%)",
        "rgb(91 154 255 / 23%)",
    ),
    ("primary-ring", "transparent", "transparent"),
    ("primary-highlight", "transparent", "transparent"),
    ("primary-foreground", "#0a59cc", "#a3c6ff"),
    ("switch-on", "#3c85e9", "#4d8dff"),
    ("switch-thumb", "#ffffff", "#ffffff"),
    ("track", "#d5dae1", "#3a424d"),
    ("control-on", "#0060e2", "#5b9aff"),
    ("send", "#f2581b", "#f2581b"),
    (
        "scrollbar-thumb",
        "rgb(0 0 0 / 22%)",
        "rgb(255 255 255 / 26%)",
    ),
    ("scrim", "rgb(16 22 30 / 30%)", "rgb(0 0 0 / 50%)"),
    (
        "viewer-scrim",
        "oklch(0.14 0 0 / 92%)",
        "oklch(0.14 0 0 / 92%)",
    ),
    ("toast", "#ffffff", "#212124"),
    ("toast-foreground", "#383838", "#d0d0d0"),
    ("toast-success", "#2e7550", "#6fbf8f"),
    ("toast-warning", "#936600", "#d9b463"),
    ("toast-info", "#48525f", "#aeb6c1"),
    ("toast-muted", "#686868", "#98989b"),
    ("tooltip-bg", "#1f1f1f", "#2c2c30"),
    ("tooltip-fg", "#ffffff", "#f4f4f5"),
    ("tooltip-border", "transparent", "rgb(255 255 255 / 14%)"),
    (
        "mark",
        "oklch(0.88 0.14 92 / 55%)",
        "oklch(0.8 0.13 88 / 32%)",
    ),
    ("checker", "rgb(20 26 34 / 5%)", "rgb(230 236 245 / 7%)"),
    ("agent-opencode", "oklch(0.6 0 0)", "oklch(0.74 0 0)"),
    (
        "agent-pi",
        "oklch(0.852 0.114 83.4)",
        "oklch(0.749 0.115 84.2)",
    ),
    ("agent-other", "oklch(0.8 0 0)", "oklch(0.46 0 0)"),
    ("heat-hue", "#fa5615", "#fa6e28"),
    ("heat-0", "rgb(20 26 34 / 5.5%)", "#2a2a2d"),
    ("context-1", "#2a78d6", "#3987e5"),
    ("context-2", "#eb6834", "#d95926"),
    ("context-3", "#1baf7a", "#199e70"),
    ("context-4", "#eda100", "#c98500"),
    ("context-5", "#7e8792", "#8a939e"),
    ("context-6", "#a3aab3", "#69727d"),
    ("context-7", "#c5cad1", "#4f5761"),
    ("limit-ok", "#2a78d6", "#3987e5"),
    ("limit-warn", "#e5a000", "#d4a017"),
    ("limit-bad", "#dc3f3a", "#e5605a"),
    ("usage-green", "#2b9a3f", "#4cc15a"),
    ("usage-blue", "#2a78d6", "#3987e5"),
    ("usage-orange", "#d46a00", "#f2a03d"),
    ("usage-red", "#dc3f3a", "#e5605a"),
    ("syntax-keyword", "#8250df", "#c29bff"),
    ("syntax-string", "#1a7f4b", "#5cc08e"),
    ("syntax-number", "#b05800", "#f0a35e"),
    ("syntax-function", "#2463c7", "#79b0ff"),
    ("syntax-type", "#8a6100", "#e3b341"),
    ("syntax-comment", "#8a929c", "#7d8590"),
    ("diff-add", "rgb(26 127 75 / 9%)", "rgb(63 185 120 / 12%)"),
    (
        "diff-add-word",
        "rgb(26 127 75 / 22%)",
        "rgb(63 185 120 / 28%)",
    ),
    ("diff-del", "rgb(207 34 46 / 7%)", "rgb(248 81 73 / 10%)"),
    (
        "diff-del-word",
        "rgb(207 34 46 / 20%)",
        "rgb(248 81 73 / 28%)",
    ),
    ("diff-mod", "rgb(0 114 226 / 7.5%)", "rgb(91 154 255 / 11%)"),
    (
        "diff-mod-word",
        "rgb(0 114 226 / 18%)",
        "rgb(91 154 255 / 27%)",
    ),
    ("diff-mod-accent", "#2f7fd6", "#69a6f8"),
    (
        "diff-gone",
        "rgb(98 109 124 / 13%)",
        "rgb(154 164 178 / 14%)",
    ),
    (
        "diff-gone-word",
        "rgb(98 109 124 / 24%)",
        "rgb(154 164 178 / 26%)",
    ),
    ("code-success", "#1a7f4b", "#5cc08e"),
    ("code-danger", "#cf222e", "#ff7b72"),
    ("code-inline", "#a8431c", "#f2a27c"),
    ("terminal-background", "#ffffff", "#141416"),
    ("terminal-foreground", "#383838", "#d0d0d0"),
    ("terminal-cursor", "#f2581b", "#f2581b"),
    (
        "terminal-selection",
        "rgb(242 88 27 / 22%)",
        "rgb(242 88 27 / 22%)",
    ),
    ("ansi-black", "#222222", "#43454a"),
    ("ansi-red", "#c4352b", "#f07167"),
    ("ansi-green", "#16a34a", "#4ade80"),
    ("ansi-yellow", "#b25b0c", "#f2a65a"),
    ("ansi-blue", "#2f5d9c", "#7fa8e8"),
    ("ansi-magenta", "#5b5bd6", "#a5a5ff"),
    ("ansi-cyan", "#1988b4", "#5fc8e8"),
    ("ansi-white", "#5c616a", "#d4d4d4"),
    ("ansi-bright-black", "#737780", "#74767c"),
    ("ansi-bright-red", "#d4473c", "#f4948c"),
    ("ansi-bright-green", "#3a9160", "#7fcca4"),
    ("ansi-bright-yellow", "#b07c00", "#e5bd6a"),
    ("ansi-bright-blue", "#3d72b8", "#9fbff0"),
    ("ansi-bright-magenta", "#a24f98", "#e3a9dd"),
    ("ansi-bright-cyan", "#358597", "#90d2e0"),
    ("ansi-bright-white", "#8c919b", "#ececec"),
    (
        "message-user-bg",
        "rgb(0 0 0 / 4%)",
        "rgb(255 255 255 / 6%)",
    ),
    (
        "message-user-fg",
        "rgb(0 0 0 / 88%)",
        "rgb(255 255 255 / 90%)",
    ),
    ("message-user-border", "transparent", "transparent"),
    ("message-agent-bg", "transparent", "transparent"),
    (
        "message-agent-fg",
        "rgb(0 0 0 / 78%)",
        "rgb(255 255 255 / 80%)",
    ),
    ("message-agent-border", "transparent", "transparent"),
    (
        "link-underline-color",
        "rgb(0 0 0 / 16%)",
        "rgb(255 255 255 / 18%)",
    ),
    ("link-underline-hover-color", "#10161e", "#e8ecf1"),
    ("link-icon-bg", "transparent", "transparent"),
    ("code-block-header-bg", "transparent", "transparent"),
    ("code-block-header-fg", "#5c5c5c", "#ababad"),
    ("code-block-border", "transparent", "rgb(255 255 255 / 5%)"),
    ("composer-bg", "#ffffff", "#1c1c1e"),
    ("composer-tray-bg", "#f5f5f5", "#161618"),
    (
        "composer-border",
        "rgb(0 0 0 / 6%)",
        "rgb(255 255 255 / 8%)",
    ),
    ("composer-fg", "rgb(0 0 0 / 88%)", "rgb(255 255 255 / 90%)"),
    (
        "composer-send-bg",
        "rgb(0 96 226 / 9%)",
        "rgb(91 154 255 / 16%)",
    ),
    ("composer-send-fg", "#0a59cc", "#a3c6ff"),
    (
        "sidebar-item-fg",
        "rgb(0 0 0 / 78%)",
        "rgb(255 255 255 / 80%)",
    ),
    (
        "sidebar-item-hover-bg",
        "rgb(0 0 0 / 2.5%)",
        "rgb(255 255 255 / 4%)",
    ),
    (
        "sidebar-item-hover-fg",
        "rgb(0 0 0 / 88%)",
        "rgb(255 255 255 / 90%)",
    ),
    (
        "sidebar-item-active-bg",
        "rgb(0 0 0 / 4%)",
        "rgb(255 255 255 / 6%)",
    ),
    (
        "sidebar-item-active-fg",
        "rgb(0 0 0 / 88%)",
        "rgb(255 255 255 / 90%)",
    ),
    (
        "sidebar-group-fg",
        "rgb(0 0 0 / 42%)",
        "rgb(255 255 255 / 42%)",
    ),
    ("tab-track-bg", "rgb(0 0 0 / 5.5%)", "rgb(0 0 0 / 32%)"),
    ("tab-bg", "transparent", "transparent"),
    ("tab-fg", "#5c5c5c", "#9898a1"),
    ("tab-hover-bg", "rgb(0 0 0 / 4%)", "rgb(255 255 255 / 6%)"),
    ("tab-hover-fg", "#1f1f1f", "#f2f2f5"),
    ("tab-active-bg", "rgb(0 0 0 / 6%)", "#2e2e30"),
    ("tab-active-fg", "#1f1f1f", "#f2f2f5"),
    ("tab-indicator", "#1f1f1f", "#e6e6e7"),
    ("button-secondary-bg", "#f4f4f5", "#2a2a2d"),
    ("button-secondary-fg", "#383838", "#d0d0d0"),
    (
        "button-secondary-hover-bg",
        "rgb(0 0 0 / 4%)",
        "rgb(255 255 255 / 6%)",
    ),
    ("button-outline-bg", "#ffffff", "#212124"),
    ("button-outline-fg", "#383838", "#d0d0d0"),
    (
        "button-outline-border",
        "rgb(0 0 0 / 10%)",
        "rgb(255 255 255 / 12%)",
    ),
    ("button-ghost-fg", "#5c5c5c", "#ababad"),
    (
        "button-ghost-hover-bg",
        "rgb(0 0 0 / 4%)",
        "rgb(255 255 255 / 6%)",
    ),
    ("button-destructive-bg", "#dc2626", "#dc2626"),
    ("button-destructive-fg", "#ffffff", "#ffffff"),
    ("switch-off", "#c8c8cc", "#3a3a3f"),
    (
        "scrollbar-thumb-hover",
        "rgb(0 0 0 / 34%)",
        "rgb(255 255 255 / 38%)",
    ),
    (
        "scrollbar-thumb-active",
        "rgb(0 0 0 / 46%)",
        "rgb(255 255 255 / 50%)",
    ),
    ("scrollbar-track", "transparent", "transparent"),
    (
        "scrollbar-track-hover",
        "rgb(0 0 0 / 4%)",
        "rgb(255 255 255 / 6%)",
    ),
    (
        "scrollbar-track-active",
        "rgb(0 0 0 / 6%)",
        "rgb(255 255 255 / 8%)",
    ),
    ("subagent-bg", "#ffffff", "#1b1b1e"),
    (
        "subagent-border",
        "rgb(0 0 0 / 6%)",
        "rgb(255 255 255 / 8%)",
    ),
    ("subagent-done", "#2e7550", "#6fbf8f"),
    ("subagent-done-bg", "transparent", "transparent"),
    (
        "subagent-done-border",
        "rgb(0 0 0 / 6%)",
        "rgb(255 255 255 / 8%)",
    ),
    ("subagent-stopped", "#686868", "#98989b"),
    ("subagent-stopped-bg", "transparent", "transparent"),
    (
        "subagent-stopped-border",
        "rgb(0 0 0 / 6%)",
        "rgb(255 255 255 / 8%)",
    ),
    ("subagent-failed", "#ac3b2d", "#ea8a7d"),
    ("subagent-failed-bg", "transparent", "transparent"),
    (
        "subagent-failed-border",
        "rgb(0 0 0 / 6%)",
        "rgb(255 255 255 / 8%)",
    ),
    ("status-dot-running", "#0060e2", "#5b9aff"),
    ("status-dot-active", "#f2581b", "#f2581b"),
    ("status-dot-waiting", "#fa5615", "#fa6e28"),
    ("status-dot-done", "#2e7550", "#6fbf8f"),
    ("status-dot-error", "#ac3b2d", "#ea8a7d"),
    ("status-dot-warning", "#936600", "#d9b463"),
    (
        "status-dot-idle",
        "rgb(0 0 0 / 16%)",
        "rgb(255 255 255 / 18%)",
    ),
    ("status-dot-live", "#22a06b", "#22a06b"),
    ("status-dot-unread", "#0060e2", "#5b9aff"),
    (
        "terminal-selection-inactive",
        "rgb(0 0 0 / 10%)",
        "rgb(255 255 255 / 12%)",
    ),
    (
        "terminal-scrollbar",
        "rgb(0 0 0 / 22%)",
        "rgb(255 255 255 / 26%)",
    ),
    (
        "terminal-scrollbar-hover",
        "rgb(0 0 0 / 34%)",
        "rgb(255 255 255 / 38%)",
    ),
    (
        "terminal-scrollbar-active",
        "rgb(0 0 0 / 46%)",
        "rgb(255 255 255 / 50%)",
    ),
    ("terminal-match", "#fde68a", "#5c4814"),
    ("terminal-match-fg", "#1c1917", "#fef3c7"),
    ("terminal-match-active", "#f2581b", "#ff6a2b"),
    ("terminal-match-active-fg", "#ffffff", "#111113"),
    ("diagram-node-bg", "#ffffff", "#202026"),
    ("diagram-node-border", "#d5dae3", "#34363f"),
    ("diagram-primary-bg", "#eef4fe", "#1b2538"),
    ("diagram-primary-border", "#adc9f7", "#324d78"),
    ("diagram-primary-ink", "#164999", "#9bc0fb"),
    ("diagram-cluster-bg", "#f7f8fa", "#1a1b20"),
    ("diagram-edge", "#9ca5b4", "#626977"),
    ("diagram-label-bg", "#ffffff", "#141416"),
    ("diff-bg", "#f5f5f7", "#1b1b1f"),
    ("diff-modified", "#009fff", "#69b1ff"),
    ("diff-gutter-fg", "#8a929c", "#7d8590"),
    ("diff-separator-bg", "#f4f4f5", "#2a2a2d"),
    (
        "diff-selection-bg",
        "rgb(0 96 226 / 28%)",
        "rgb(91 154 255 / 38%)",
    ),
    ("canvas", "#ffffff", "#ffffff"),
    ("canvas-ink", "#000000", "#000000"),
    (
        "comment-mark",
        "rgb(0 96 226 / 14%)",
        "rgb(91 154 255 / 22%)",
    ),
    ("tray-tile-bg", "#f3f6fa", "#212124"),
    ("tray-ink", "#141a33", "#f4f4f5"),
    ("tray-accent", "#2f6fe4", "#6b9bff"),
    ("tray-fox", "#f2581b", "#ff6b2c"),
    ("tray-pos", "#1f9d63", "#3fbf86"),
    ("tray-danger", "#d8423b", "#f06e67"),
    ("tray-warn-ink", "#b4690e", "#fbbf24"),
    ("kind-web", "#2d6e7e", "#6cc0d2"),
    ("kind-canvas", "#7653c9", "#a88beb"),
    ("kind-document", "#2f6bd1", "#7fa9f2"),
    ("kind-slides", "#c65a14", "#f2a066"),
    ("kind-sheet", "#1f7a4d", "#74cf9c"),
    ("kind-diagram", "#a8386b", "#ef93b8"),
    ("diagram-gray-fill", "#f1f2f4", "#2b2c30"),
    ("diagram-gray-line", "#a4a8b0", "#6c6f77"),
    ("diagram-blue-fill", "#e8effb", "#1d2a40"),
    ("diagram-blue-line", "#7fa5e6", "#4f78bd"),
    ("diagram-green-fill", "#e6f2eb", "#1b3126"),
    ("diagram-green-line", "#74b494", "#458a67"),
    ("diagram-amber-fill", "#faf1dd", "#352b17"),
    ("diagram-amber-line", "#d3a94c", "#957431"),
    ("diagram-red-fill", "#f9e9e6", "#3a2320"),
    ("diagram-red-line", "#d98c80", "#a85d52"),
    ("diagram-violet-fill", "#f0ebfa", "#2b2440"),
    ("diagram-violet-line", "#a78fdd", "#7a62b5"),
    ("bot-avatar-fox-paper", "#fa5615", "#fa5615"),
    ("bot-avatar-slate-paper", "#5d6e84", "#5d6e84"),
    ("bot-avatar-sage-paper", "#2e9e64", "#2e9e64"),
    ("bot-avatar-indigo-paper", "#4f5be6", "#4f5be6"),
    ("bot-avatar-amber-paper", "#f2a516", "#f2a516"),
    ("bot-avatar-rose-paper", "#e8457a", "#e8457a"),
    ("bot-avatar-cyan-paper", "#169cb8", "#169cb8"),
    ("bot-avatar-plum-paper", "#9455d0", "#9455d0"),
    ("agent-teal", "#2f8f83", "#45a99a"),
    ("agent-violet", "#7a5cc0", "#9a80dc"),
    ("agent-amber", "#b07a12", "#d29a32"),
    ("agent-rose", "#c0466c", "#da6489"),
    ("agent-green", "#4b8a39", "#6aac55"),
    ("agent-slate", "#66707e", "#8d96a4"),
    ("project-icon-red", "#cf4237", "#f07b72"),
    ("project-icon-orange", "#d45e16", "#f5904c"),
    ("project-icon-yellow", "#b07908", "#e6b84c"),
    ("project-icon-green", "#2a854e", "#5cc185"),
    ("project-icon-blue", "#246fd1", "#68a6f8"),
    ("project-icon-purple", "#7a56c4", "#a98be8"),
    ("project-icon-pink", "#c44474", "#eb7ca4"),
    ("project-icon-slate", "#626d7c", "#9aa4b2"),
    ("project-folder-tab", "#1a8cf0", "#1a8cf0"),
    ("project-folder-body", "#45b6ff", "#45b6ff"),
    ("pane-agent", "#f2581b", "#ff6a2b"),
    ("pane-asks", "#a855f7", "#c084fc"),
    ("pane-you", "#0ea5e9", "#38bdf8"),
    ("onboarding-sky-top", "#e3ecf8", "#0b1122"),
    ("onboarding-sky-low", "#e6ebf2", "#13151b"),
    ("composer-ultra-text", "#7c3aed", "#a78bfa"),
    ("destructive-foreground", "#ffffff", "#121213"),
    ("on-fill", "#ffffff", "#ffffff"),
];

pub(super) const THEME_BACKGROUND_TOKENS: &[&str] = &[
    "bg-app",
    "bg-sidebar",
    "bg-surface",
    "bg-subtle",
    "bg-code-inline",
    "bg-code-block",
    "bg-hover",
    "bg-selected",
    "bg-raised",
    "queue-back",
    "tooltip-bg",
    "toast",
    "scrim",
    "viewer-scrim",
];

pub(super) const PREVIEW_TOKENS: &[&str] = &[
    "bg-app",
    "bg-sidebar",
    "bg-surface",
    "bg-subtle",
    "bg-selected",
    "border-default",
    "border-subtle",
    "border-strong",
    "primary-from",
    "primary-to",
    "primary-foreground",
];

pub(super) fn is_theme_token(name: &str) -> bool {
    BUILTIN_TOKENS.iter().any(|(token, _, _)| *token == name)
}

pub(super) fn is_theme_background_token(name: &str) -> bool {
    THEME_BACKGROUND_TOKENS.contains(&name)
}

pub(super) fn builtin_token_value(mode: ThemeMode, token: &str) -> Option<&'static str> {
    BUILTIN_TOKENS.iter().find_map(|(name, light, dark)| {
        if *name == token {
            Some(match mode {
                ThemeMode::Light => *light,
                ThemeMode::Dark => *dark,
            })
        } else {
            None
        }
    })
}

const THEME_FALLBACKS: &[(&str, &str)] = &[
    ("primary-to", "primary-from"),
    ("primary-hover-from", "primary-from"),
    ("primary-hover-to", "primary-to"),
    ("primary-foreground", "bg-surface"),
    ("bg-raised", "bg-surface"),
    ("track", "border-default"),
    ("control-on", "attention"),
    ("switch-on", "control-on"),
    ("send", "control-on"),
    ("code-success", "success"),
    ("code-danger", "danger"),
    ("code-inline", "text-primary"),
    ("message-user-bg", "bg-hover"),
    ("message-user-fg", "text-primary"),
    ("message-agent-fg", "text-primary"),
    ("link-underline-color", "border-strong"),
    ("link-underline-hover-color", "link-hover"),
    ("code-block-header-fg", "text-secondary"),
    ("composer-bg", "bg-surface"),
    ("composer-tray-bg", "bg-subtle"),
    ("composer-border", "border-subtle"),
    ("composer-fg", "text-primary"),
    ("composer-send-bg", "primary-from"),
    ("composer-send-fg", "primary-foreground"),
    ("sidebar-item-fg", "text-secondary"),
    ("sidebar-item-hover-bg", "bg-hover"),
    ("sidebar-item-hover-fg", "text-primary"),
    ("sidebar-item-active-bg", "bg-selected"),
    ("sidebar-item-active-fg", "text-primary"),
    ("sidebar-group-fg", "text-disabled"),
    ("tab-track-bg", "bg-hover"),
    ("tab-fg", "text-secondary"),
    ("tab-hover-bg", "bg-hover"),
    ("tab-hover-fg", "text-primary"),
    ("tab-active-bg", "bg-app"),
    ("tab-active-fg", "text-primary"),
    ("tab-indicator", "text-primary"),
    ("button-secondary-bg", "bg-subtle"),
    ("button-secondary-fg", "text-primary"),
    ("button-secondary-hover-bg", "bg-hover"),
    ("button-outline-bg", "bg-surface"),
    ("button-outline-fg", "text-primary"),
    ("button-outline-border", "border-default"),
    ("button-ghost-fg", "text-secondary"),
    ("button-ghost-hover-bg", "bg-hover"),
    ("button-destructive-bg", "danger"),
    ("button-destructive-fg", "bg-surface"),
    ("switch-off", "track"),
    ("scrollbar-thumb-hover", "scrollbar-thumb"),
    ("scrollbar-thumb-active", "scrollbar-thumb-hover"),
    ("scrollbar-track-hover", "bg-hover"),
    ("scrollbar-track-active", "bg-selected"),
    ("subagent-bg", "bg-surface"),
    ("subagent-border", "border-subtle"),
    ("subagent-done", "success"),
    ("subagent-done-border", "border-subtle"),
    ("subagent-stopped", "text-tertiary"),
    ("subagent-stopped-border", "border-subtle"),
    ("subagent-failed", "danger"),
    ("subagent-failed-border", "border-subtle"),
    ("status-dot-running", "control-on"),
    ("status-dot-active", "send"),
    ("status-dot-waiting", "attention-dot"),
    ("status-dot-done", "success"),
    ("status-dot-error", "danger"),
    ("status-dot-warning", "warning"),
    ("status-dot-idle", "border-strong"),
    ("status-dot-live", "success"),
    ("status-dot-unread", "control-on"),
    ("limit-ok", "info"),
    ("limit-warn", "warning"),
    ("limit-bad", "danger"),
    ("usage-green", "success"),
    ("usage-blue", "info"),
    ("usage-orange", "attention-dot"),
    ("usage-red", "danger"),
    ("terminal-background", "bg-app"),
    ("terminal-foreground", "text-primary"),
    ("terminal-match-fg", "text-primary"),
    ("terminal-match-active", "control-on"),
    ("terminal-match-active-fg", "terminal-background"),
    ("diagram-node-bg", "bg-surface"),
    ("diagram-node-border", "border-default"),
    ("diagram-primary-ink", "text-primary"),
    ("diagram-cluster-bg", "bg-subtle"),
    ("diagram-edge", "border-strong"),
    ("diagram-label-bg", "bg-app"),
    ("syntax-comment", "text-tertiary"),
    ("diff-bg", "bg-code-block"),
    ("diff-modified", "control-on"),
    ("diff-mod-accent", "diff-modified"),
    ("diff-gutter-fg", "syntax-comment"),
    ("diff-separator-bg", "bg-subtle"),
    ("diff-selection-bg", "selection"),
    ("tray-ink", "text-primary"),
    ("tray-accent", "control-on"),
    ("tray-fox", "send"),
    ("tray-pos", "success"),
    ("tray-danger", "danger"),
    ("tray-warn-ink", "warning"),
    ("kind-web", "ansi-cyan"),
    ("kind-canvas", "ansi-magenta"),
    ("kind-document", "ansi-blue"),
    ("kind-slides", "attention"),
    ("kind-sheet", "success"),
    ("kind-diagram", "ansi-red"),
    ("bot-avatar-fox-paper", "attention-dot"),
    ("bot-avatar-slate-paper", "text-tertiary"),
    ("bot-avatar-sage-paper", "ansi-green"),
    ("bot-avatar-indigo-paper", "ansi-blue"),
    ("bot-avatar-amber-paper", "ansi-yellow"),
    ("bot-avatar-rose-paper", "ansi-red"),
    ("bot-avatar-cyan-paper", "ansi-cyan"),
    ("bot-avatar-plum-paper", "ansi-magenta"),
    ("agent-teal", "ansi-cyan"),
    ("agent-violet", "ansi-magenta"),
    ("agent-amber", "warning"),
    ("agent-rose", "danger"),
    ("agent-green", "success"),
    ("agent-slate", "text-tertiary"),
    ("project-icon-red", "ansi-red"),
    ("project-icon-orange", "attention-dot"),
    ("project-icon-yellow", "ansi-yellow"),
    ("project-icon-green", "ansi-green"),
    ("project-icon-blue", "ansi-blue"),
    ("project-icon-purple", "ansi-magenta"),
    ("project-icon-pink", "ansi-bright-magenta"),
    ("project-icon-slate", "text-tertiary"),
    ("project-folder-tab", "ansi-blue"),
    ("pane-agent", "send"),
    ("pane-asks", "merged"),
    ("pane-you", "info"),
    ("composer-ultra-text", "ansi-magenta"),
    ("destructive-foreground", "bg-surface"),
];

const TOAST_SURFACE_FALLBACKS: &[(&str, &str)] = &[
    ("toast", "bg-surface"),
    ("toast-foreground", "text-primary"),
    ("toast-success", "success"),
    ("toast-warning", "warning"),
    ("toast-info", "info"),
    ("toast-muted", "text-tertiary"),
];

fn has_color_val(colors: &BTreeMap<String, String>, token: &str) -> bool {
    colors.get(token).is_some_and(|v| !v.trim().is_empty())
}

pub(super) fn theme_fallbacks(
    colors: &BTreeMap<String, String>,
) -> Vec<(&'static str, &'static str)> {
    let mut taken: HashSet<&'static str> = HashSet::new();
    let mut out = Vec::new();
    for &(token, from) in THEME_FALLBACKS {
        if has_color_val(colors, token) || (!has_color_val(colors, from) && !taken.contains(from)) {
            continue;
        }
        taken.insert(token);
        out.push((token, from));
    }
    if !has_color_val(colors, "toast") && has_color_val(colors, "bg-surface") {
        for &(token, from) in TOAST_SURFACE_FALLBACKS {
            if has_color_val(colors, token)
                || (!has_color_val(colors, from) && !taken.contains(from))
            {
                continue;
            }
            taken.insert(token);
            out.push((token, from));
        }
    }
    out
}

pub(super) fn theme_colors(theme: Option<&Theme>, mode: ThemeMode) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for &(token, light, dark) in BUILTIN_TOKENS {
        out.insert(
            token.to_owned(),
            match mode {
                ThemeMode::Light => light.to_owned(),
                ThemeMode::Dark => dark.to_owned(),
            },
        );
    }
    let own = theme.and_then(|t| t.variant(mode)).map(|v| &v.colors);
    if let Some(own) = own {
        for (k, v) in own {
            out.insert(k.clone(), v.clone());
        }
        for (token, from) in theme_fallbacks(own) {
            if let Some(val) = out.get(from).cloned() {
                out.insert(token.to_owned(), val);
            }
        }
    }
    out
}

#[derive(Clone, Debug)]
pub(super) struct ContrastIssue {
    pub mode: ThemeMode,
    pub fg: &'static str,
    pub bg: &'static str,
    pub ratio: f64,
}

impl ContrastIssue {
    pub(super) fn to_json(&self) -> Value {
        json!({
            "mode": self.mode.as_str(),
            "fg": self.fg,
            "bg": self.bg,
            "ratio": self.ratio,
        })
    }
}

struct ContrastGroup {
    fg: &'static str,
    on: &'static [&'static str],
    min_ratio: f64,
}

const CONTRAST_GROUPS: &[ContrastGroup] = &[
    ContrastGroup {
        fg: "text-primary",
        on: &[
            "bg-app",
            "bg-sidebar",
            "bg-surface",
            "bg-subtle",
            "bg-code-inline",
            "bg-code-block",
            "bg-hover",
            "bg-selected",
            "bg-raised",
            "danger-tint",
            "success-tint",
            "info-tint",
            "warning-tint",
            "diff-add",
            "diff-add-word",
            "diff-mod",
            "diff-mod-word",
            "diff-gone",
            "diff-gone-word",
        ],
        min_ratio: MIN_CONTRAST_AA,
    },
    ContrastGroup {
        fg: "text-secondary",
        on: &[
            "bg-app",
            "bg-sidebar",
            "bg-surface",
            "bg-subtle",
            "bg-code-block",
            "bg-hover",
            "bg-selected",
            "bg-raised",
        ],
        min_ratio: MIN_CONTRAST_AA,
    },
    ContrastGroup {
        fg: "text-tertiary",
        on: &[
            "bg-app",
            "bg-sidebar",
            "bg-surface",
            "bg-subtle",
            "bg-code-block",
            "bg-hover",
            "bg-raised",
        ],
        min_ratio: MIN_CONTRAST_AA,
    },
    ContrastGroup {
        fg: "text-placeholder",
        on: &["bg-surface", "bg-app", "bg-sidebar"],
        min_ratio: MIN_CONTRAST_AA,
    },
    ContrastGroup {
        fg: "attention",
        on: &["bg-app", "bg-sidebar", "bg-surface"],
        min_ratio: MIN_CONTRAST_AA,
    },
    ContrastGroup {
        fg: "code-inline",
        on: &["bg-code-inline"],
        min_ratio: MIN_CONTRAST_AA,
    },
    ContrastGroup {
        fg: "danger",
        on: &[
            "bg-app",
            "bg-sidebar",
            "bg-surface",
            "bg-subtle",
            "bg-code-block",
            "bg-hover",
            "danger-tint",
        ],
        min_ratio: MIN_CONTRAST_AA,
    },
    ContrastGroup {
        fg: "success",
        on: &[
            "bg-app",
            "bg-sidebar",
            "bg-surface",
            "bg-code-block",
            "success-tint",
        ],
        min_ratio: MIN_CONTRAST_AA,
    },
    ContrastGroup {
        fg: "info",
        on: &[
            "bg-app",
            "bg-sidebar",
            "bg-surface",
            "info-tint",
            "info-tint-hover",
        ],
        min_ratio: MIN_CONTRAST_AA,
    },
    ContrastGroup {
        fg: "merged",
        on: &[
            "bg-app",
            "bg-sidebar",
            "bg-surface",
            "bg-subtle",
            "bg-hover",
            "bg-selected",
        ],
        min_ratio: MIN_CONTRAST_AA,
    },
    ContrastGroup {
        fg: "warning",
        on: &["bg-app", "bg-sidebar", "bg-surface", "warning-tint"],
        min_ratio: MIN_CONTRAST_AA,
    },
    ContrastGroup {
        fg: "link",
        on: &["bg-app", "bg-surface", "bg-subtle"],
        min_ratio: MIN_CONTRAST_AA,
    },
    ContrastGroup {
        fg: "link-hover",
        on: &["bg-app", "bg-surface", "bg-subtle"],
        min_ratio: MIN_CONTRAST_AA,
    },
    ContrastGroup {
        fg: "switch-on",
        on: &["bg-app", "bg-sidebar", "bg-surface"],
        min_ratio: 3.0,
    },
    ContrastGroup {
        fg: "control-on",
        on: &["bg-app", "bg-sidebar", "bg-surface"],
        min_ratio: 3.0,
    },
    ContrastGroup {
        fg: "send",
        on: &["bg-surface"],
        min_ratio: 3.0,
    },
    ContrastGroup {
        fg: "on-fill",
        on: &["send"],
        min_ratio: 3.0,
    },
    ContrastGroup {
        fg: "syntax-keyword",
        on: &["bg-code-block", "bg-app"],
        min_ratio: MIN_CONTRAST_AA,
    },
    ContrastGroup {
        fg: "syntax-string",
        on: &["bg-code-block", "bg-app"],
        min_ratio: MIN_CONTRAST_AA,
    },
    ContrastGroup {
        fg: "syntax-number",
        on: &["bg-code-block", "bg-app"],
        min_ratio: MIN_CONTRAST_AA,
    },
    ContrastGroup {
        fg: "syntax-function",
        on: &["bg-code-block", "bg-app"],
        min_ratio: MIN_CONTRAST_AA,
    },
    ContrastGroup {
        fg: "syntax-type",
        on: &["bg-code-block", "bg-app"],
        min_ratio: MIN_CONTRAST_AA,
    },
    ContrastGroup {
        fg: "code-success",
        on: &["bg-code-block", "bg-app"],
        min_ratio: MIN_CONTRAST_AA,
    },
    ContrastGroup {
        fg: "code-danger",
        on: &["bg-code-block", "bg-app"],
        min_ratio: MIN_CONTRAST_AA,
    },
    ContrastGroup {
        fg: "bg-surface",
        on: &["text-primary", "attention"],
        min_ratio: MIN_CONTRAST_AA,
    },
    ContrastGroup {
        fg: "primary-foreground",
        on: &["primary-from", "primary-hover-from"],
        min_ratio: MIN_CONTRAST_AA,
    },
    ContrastGroup {
        fg: "bg-app",
        on: &["text-primary"],
        min_ratio: MIN_CONTRAST_AA,
    },
    ContrastGroup {
        fg: "toast-foreground",
        on: &["toast"],
        min_ratio: MIN_CONTRAST_AA,
    },
    ContrastGroup {
        fg: "tooltip-fg",
        on: &["tooltip-bg"],
        min_ratio: MIN_CONTRAST_AA,
    },
];

fn region_for_bg(token: &str) -> Option<ThemeBackgroundRegion> {
    match token {
        "bg-sidebar" => Some(ThemeBackgroundRegion::Sidebar),
        "bg-app" => Some(ThemeBackgroundRegion::Thread),
        "bg-surface" => Some(ThemeBackgroundRegion::Composer),
        _ => None,
    }
}

fn background_under_overlay(
    bg: &ThemeBackground,
    surface_fallback: Option<Rgba>,
    window_bases: &[Rgba],
) -> Vec<Rgba> {
    let img_opacity = bg.opacity.unwrap_or(1.0);
    let overlay_parsed = bg.overlay.as_deref().and_then(parse_color);
    let overlay_alpha = overlay_parsed
        .map(|c| clamp01(c.a * bg.overlay_opacity.unwrap_or(1.0)))
        .unwrap_or(0.0);
    let overlay_layer = overlay_parsed
        .map(|c| Rgba {
            a: overlay_alpha,
            ..c
        })
        .unwrap_or(Rgba {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        });
    let under_bases: Vec<Rgba> = if let Some(sf) = surface_fallback
        && (sf.a - 1.0).abs() < 1e-12
    {
        vec![sf]
    } else if !window_bases.is_empty() {
        window_bases.to_vec()
    } else {
        vec![BLACK, WHITE]
    };

    let mut out = Vec::with_capacity(under_bases.len() * 2);
    for under_base in under_bases {
        for extreme in [BLACK, WHITE] {
            let media_pixel = if img_opacity < 1.0 {
                composite_over(
                    Rgba {
                        a: img_opacity,
                        ..extreme
                    },
                    under_base,
                )
            } else {
                extreme
            };
            out.push(composite_over(overlay_layer, media_pixel));
        }
    }
    out
}

fn own_code(theme: Option<&Theme>, mode: ThemeMode) -> bool {
    let Some(code) = theme
        .and_then(|t| t.variant(mode))
        .and_then(|v| v.code.as_deref())
    else {
        return false;
    };
    is_code_preset(code)
        || (code.starts_with("assets/") && code.to_ascii_lowercase().ends_with(".json"))
}

pub(super) fn theme_contrast(theme: Option<&Theme>) -> Vec<ContrastIssue> {
    let light_colors = theme_colors(theme, ThemeMode::Light);
    let dark_colors = theme_colors(theme, ThemeMode::Dark);
    let active_modes: Vec<ThemeMode> = match theme {
        Some(t) => ThemeMode::ALL
            .into_iter()
            .filter(|&m| t.has_mode(m))
            .collect(),
        None => ThemeMode::ALL.to_vec(),
    };

    let mut issues = Vec::new();
    for mode in active_modes {
        let map = match mode {
            ThemeMode::Light => &light_colors,
            ThemeMode::Dark => &dark_colors,
        };
        let mut parsed: HashMap<&str, Option<Rgba>> = HashMap::new();
        let mut read = |token: &'static str| -> Option<Rgba> {
            if let Some(&cached) = parsed.get(token) {
                return cached;
            }
            let val = map
                .get(token)
                .and_then(|v| parse_color(v).or_else(|| parse_gradient_fallback(v)));
            parsed.insert(token, val);
            val
        };

        let mode_bgs: Option<ThemeBackgrounds> = theme.and_then(|t| t.resolve_backgrounds(mode));
        let mode_win: Option<ThemeWindowStyle> = theme.and_then(|t| t.resolve_window(mode));
        let window_translucent = mode_win
            .as_ref()
            .and_then(|w| w.material.as_deref())
            .is_some_and(|m| m != "none");
        let window_opacity = mode_win.as_ref().and_then(|w| w.opacity).unwrap_or(1.0);

        let raw_window_bases: Vec<Rgba> = if let Some(win_bg) = mode_bgs
            .as_ref()
            .and_then(|b| b.get(&ThemeBackgroundRegion::Window))
        {
            background_under_overlay(
                win_bg,
                read("bg-sidebar").or_else(|| read("bg-app")),
                &[BLACK, WHITE],
            )
        } else if window_translucent {
            let desk = read("bg-sidebar").or_else(|| read("bg-app"));
            [BLACK, WHITE]
                .into_iter()
                .map(|extreme| match desk {
                    Some(d) => composite_over(
                        Rgba {
                            a: clamp01(d.a * window_opacity),
                            ..d
                        },
                        extreme,
                    ),
                    None => extreme,
                })
                .collect()
        } else {
            Vec::new()
        };

        let mut bases = Vec::new();
        for token in ["bg-app", "bg-sidebar", "bg-surface"] {
            let color = read(token);
            let region_bg = region_for_bg(token).and_then(|r| mode_bgs.as_ref()?.get(&r));
            if let Some(rbg) = region_bg {
                let samples = background_under_overlay(rbg, color, &raw_window_bases);
                if let Some(c) = color
                    && c.a < 1.0
                {
                    bases.extend(samples.into_iter().map(|s| composite_over(c, s)));
                } else {
                    bases.extend(samples);
                }
            } else if let Some(c) = color
                && c.a > 0.0
            {
                if c.a < 1.0 && !raw_window_bases.is_empty() {
                    bases.extend(raw_window_bases.iter().map(|&b| composite_over(c, b)));
                } else if (c.a - 1.0).abs() < 1e-12 {
                    bases.push(c);
                }
            }
        }
        if bases.is_empty() {
            for token in ["bg-app", "bg-sidebar", "bg-surface"] {
                if let Some(c) = read(token)
                    && (c.a - 1.0).abs() < 1e-12
                {
                    bases.push(c);
                }
            }
        }
        if bases.is_empty() && !raw_window_bases.is_empty() {
            bases.extend(raw_window_bases.iter().copied());
        }

        let ignore_syntax = own_code(theme, mode);
        for group in CONTRAST_GROUPS {
            if ignore_syntax && group.fg.starts_with("syntax-") {
                continue;
            }
            let Some(fg_color) = read(group.fg) else {
                continue;
            };
            for &bg in group.on {
                let bg_color = read(bg);
                let region_bg = region_for_bg(bg).and_then(|r| mode_bgs.as_ref()?.get(&r));
                let unders: Vec<Rgba> = if let Some(rbg) = region_bg {
                    let samples = background_under_overlay(rbg, bg_color, &raw_window_bases);
                    if let Some(c) = bg_color
                        && c.a < 1.0
                    {
                        samples.into_iter().map(|s| composite_over(c, s)).collect()
                    } else {
                        samples
                    }
                } else {
                    let Some(c) = bg_color else {
                        continue;
                    };
                    if c.a <= 0.0 {
                        continue;
                    }
                    if c.a < 1.0 {
                        let mut backdrop = bases.clone();
                        backdrop.extend(raw_window_bases.iter().copied());
                        backdrop.into_iter().map(|b| composite_over(c, b)).collect()
                    } else {
                        vec![c]
                    }
                };
                if unders.is_empty() {
                    continue;
                }
                let ratio = unders
                    .into_iter()
                    .map(|u| contrast_ratio(fg_color, u))
                    .fold(f64::INFINITY, f64::min);
                if ratio < group.min_ratio {
                    issues.push(ContrastIssue {
                        mode,
                        fg: group.fg,
                        bg,
                        ratio,
                    });
                }
            }
        }
    }
    issues
}

pub(super) struct InlineCodePreset {
    pub id: &'static str,
    pub light_fg: &'static str,
    pub light_bg: &'static str,
    pub dark_fg: &'static str,
    pub dark_bg: &'static str,
}

impl InlineCodePreset {
    pub(super) fn pair(&self, mode: ThemeMode) -> (&'static str, &'static str) {
        match mode {
            ThemeMode::Light => (self.light_fg, self.light_bg),
            ThemeMode::Dark => (self.dark_fg, self.dark_bg),
        }
    }
}

pub(super) const INLINE_CODE_PRESETS: &[InlineCodePreset] = &[
    InlineCodePreset {
        id: "neutral",
        light_fg: "#3f3f46",
        light_bg: "rgb(0 0 0 / 6%)",
        dark_fg: "#d4d4d8",
        dark_bg: "rgb(255 255 255 / 10%)",
    },
    InlineCodePreset {
        id: "blue",
        light_fg: "#1557b0",
        light_bg: "rgb(21 87 176 / 10%)",
        dark_fg: "#8cb8ff",
        dark_bg: "rgb(140 184 255 / 14%)",
    },
    InlineCodePreset {
        id: "mint",
        light_fg: "#116b5f",
        light_bg: "rgb(17 107 95 / 10%)",
        dark_fg: "#6ee0cc",
        dark_bg: "rgb(110 224 204 / 14%)",
    },
    InlineCodePreset {
        id: "violet",
        light_fg: "#623fb0",
        light_bg: "rgb(98 63 176 / 10%)",
        dark_fg: "#c4a8ff",
        dark_bg: "rgb(196 168 255 / 14%)",
    },
    InlineCodePreset {
        id: "fox",
        light_fg: "#a8431c",
        light_bg: "rgb(242 88 27 / 10%)",
        dark_fg: "#f2a27c",
        dark_bg: "rgb(255 106 43 / 14%)",
    },
];

pub(super) fn same_parsed_color(a: Option<&str>, b: Option<&str>) -> bool {
    let (Some(a), Some(b)) = (a, b) else {
        return false;
    };
    match (parse_color(a), parse_color(b)) {
        (Some(l), Some(r)) => {
            let eps = 1.0 / 512.0;
            (l.r - r.r).abs() <= eps
                && (l.g - r.g).abs() <= eps
                && (l.b - r.b).abs() <= eps
                && (l.a - r.a).abs() <= 0.005
        }
        _ => a.trim().eq_ignore_ascii_case(b.trim()),
    }
}

pub(super) fn color_to_picker_hex(value: &str, under: &str) -> String {
    let Some(parsed) = parse_color(value) else {
        return "#000000".to_owned();
    };
    let under_rgba = parse_color(under)
        .or_else(|| parse_gradient_fallback(under))
        .unwrap_or(WHITE);
    to_hex_over(parsed, under_rgba)
}

pub(super) fn inline_code_contrast_ratio(fg: &str, bg: &str, surface: &str) -> Option<(f64, bool)> {
    let fg_rgba = parse_color(fg)?;
    let bg_rgba = parse_color(bg)?;
    let surface_rgba = parse_color(surface).or_else(|| parse_gradient_fallback(surface))?;
    let eff_bg = composite_over(
        bg_rgba,
        Rgba {
            a: 1.0,
            ..surface_rgba
        },
    );
    let ratio = contrast_ratio(fg_rgba, eff_bg);
    Some((ratio, ratio >= MIN_CONTRAST_AA))
}

// ---------------------------------------------------------------------------
// Bundled Shiki code presets & TextMate scope mapping
// ---------------------------------------------------------------------------

pub(super) const SYNTAX_KEYS: [&str; 6] =
    ["keyword", "string", "number", "function", "type", "comment"];

const SCOPES: [&[&str]; 6] = [
    &["keyword", "storage.type", "storage.modifier"],
    &["string.quoted", "string.template"],
    &["constant.numeric", "constant.language"],
    &["entity.name.function", "support.function"],
    &["entity.name.type", "support.type", "entity.name.class"],
    &["comment"],
];

/// Entry: `(id, label, editor_fg, gutter_fg, [keyword, string, number, function, type, comment])`.
/// Sorted by English label (`localeCompare(b, 'en')`) matching `live-theme-edit.ts::codeChoices`.
pub(super) const CODE_PRESETS: &[(&str, &str, &str, &str, [&str; 6])] = &[
    (
        "andromeeda",
        "Andromeeda (dark)",
        "#D5CED9",
        "#746f77",
        [
            "#c74ded",
            "#96E072",
            "#f39c12",
            "#FFE66D",
            "#FFE66D",
            "#A0A1A7cc",
        ],
    ),
    (
        "aurora-x",
        "Aurora X (dark)",
        "",
        "#262e47bb",
        [
            "#C792EA",
            "#C3E88D",
            "#F78C6C",
            "#82AAFF",
            "#FFCB6B",
            "#546E7A italic",
        ],
    ),
    (
        "ayu-dark",
        "Ayu Dark (dark)",
        "#bfbdb6",
        "#5a6378a6",
        [
            "#ff8f40",
            "#aad94c",
            "#d2a6ff",
            "#ffb454",
            "#59c2ff",
            "#5a6673 italic",
        ],
    ),
    (
        "ayu-light",
        "Ayu Light (light)",
        "#5c6166",
        "#828e9f66",
        [
            "#fa8532",
            "#86b300",
            "#a37acc",
            "#eba400",
            "#22a4e6",
            "#adaeb1 italic",
        ],
    ),
    (
        "ayu-mirage",
        "Ayu Mirage (dark)",
        "#cccac2",
        "#707a8c80",
        [
            "#ffa659",
            "#d5ff80",
            "#dfbfff",
            "#ffcd66",
            "#73d0ff",
            "#6e7c8f italic",
        ],
    ),
    (
        "catppuccin-frappe",
        "Catppuccin Frapp\u{e9} (dark)",
        "#c6d0f5",
        "#838ba7",
        [
            "#ca9ee6",
            "#a6d189",
            "#ef9f76",
            "#8caaee italic",
            "#e5c890 italic",
            "#949cbb italic",
        ],
    ),
    (
        "catppuccin-latte",
        "Catppuccin Latte (light)",
        "#4c4f69",
        "#8c8fa1",
        [
            "#8839ef",
            "#40a02b",
            "#fe640b",
            "#1e66f5 italic",
            "#df8e1d italic",
            "#7c7f93 italic",
        ],
    ),
    (
        "catppuccin-macchiato",
        "Catppuccin Macchiato (dark)",
        "#cad3f5",
        "#8087a2",
        [
            "#c6a0f6",
            "#a6da95",
            "#f5a97f",
            "#8aadf4 italic",
            "#eed49f italic",
            "#939ab7 italic",
        ],
    ),
    (
        "catppuccin-mocha",
        "Catppuccin Mocha (dark)",
        "#cdd6f4",
        "#7f849c",
        [
            "#cba6f7",
            "#a6e3a1",
            "#fab387",
            "#89b4fa italic",
            "#f9e2af italic",
            "#9399b2 italic",
        ],
    ),
    (
        "dark-plus",
        "Dark Plus (dark)",
        "#D4D4D4",
        "",
        [
            "#569cd6", "#ce9178", "#b5cea8", "#DCDCAA", "#4EC9B0", "#6A9955",
        ],
    ),
    (
        "dracula",
        "Dracula Theme (dark)",
        "#F8F8F2",
        "#6272A4",
        [
            "#FF79C6",
            "#F1FA8C",
            "#BD93F9",
            "#50FA7B",
            "#8BE9FD italic",
            "#6272A4",
        ],
    ),
    (
        "dracula-soft",
        "Dracula Theme Soft (dark)",
        "#f6f6f4",
        "#7b7f8b",
        [
            "#f286c4",
            "#e7ee98",
            "#bf9eee",
            "#62e884",
            "#97e1f1 italic",
            "#7b7f8b",
        ],
    ),
    (
        "everforest-dark",
        "Everforest Dark (dark)",
        "#d3c6aa",
        "#7f897da0",
        [
            "#e67e80",
            "#dbbc7f",
            "#d699b6",
            "#a7c080",
            "#7fbbb3",
            "#859289 italic",
        ],
    ),
    (
        "everforest-light",
        "Everforest Light (light)",
        "#5c6a72",
        "#a4ad9ea0",
        [
            "#f85552",
            "#dfa000",
            "#df69ba",
            "#8da101",
            "#3a94c5",
            "#939f91 italic",
        ],
    ),
    (
        "github-dark",
        "GitHub Dark (dark)",
        "#e1e4e8",
        "#444d56",
        [
            "#f97583", "#9ecbff", "#79b8ff", "#b392f0", "#b392f0", "#6a737d",
        ],
    ),
    (
        "github-dark-default",
        "GitHub Dark Default (dark)",
        "#e6edf3",
        "#6e7681",
        [
            "#ff7b72", "#a5d6ff", "#79c0ff", "#d2a8ff", "#ffa657", "#8b949e",
        ],
    ),
    (
        "github-dark-dimmed",
        "GitHub Dark Dimmed (dark)",
        "#adbac7",
        "#636e7b",
        [
            "#f47067", "#96d0ff", "#6cb6ff", "#dcbdfb", "#f69d50", "#768390",
        ],
    ),
    (
        "github-dark-high-contrast",
        "GitHub Dark High Contrast (dark)",
        "#f0f3f6",
        "#9ea7b3",
        [
            "#ff9492", "#addcff", "#91cbff", "#dbb7ff", "#ffb757", "#bdc4cc",
        ],
    ),
    (
        "github-light",
        "GitHub Light (light)",
        "#24292e",
        "#1b1f234d",
        [
            "#d73a49", "#032f62", "#005cc5", "#6f42c1", "#6f42c1", "#6a737d",
        ],
    ),
    (
        "github-light-default",
        "GitHub Light Default (light)",
        "#1f2328",
        "#8c959f",
        [
            "#cf222e", "#0a3069", "#0550ae", "#8250df", "#953800", "#6e7781",
        ],
    ),
    (
        "github-light-high-contrast",
        "GitHub Light High Contrast (light)",
        "#0e1116",
        "#88929d",
        [
            "#a0111f", "#032563", "#023b95", "#622cbc", "#702c00", "#66707b",
        ],
    ),
    (
        "gruvbox-dark-hard",
        "Gruvbox Dark Hard (dark)",
        "#ebdbb2",
        "#665c54",
        [
            "#fb4934",
            "#b8bb26",
            "#d3869b",
            "#fabd2f",
            "#fabd2f",
            "#928374 italic",
        ],
    ),
    (
        "gruvbox-dark-medium",
        "Gruvbox Dark Medium (dark)",
        "#ebdbb2",
        "#665c54",
        [
            "#fb4934",
            "#b8bb26",
            "#d3869b",
            "#fabd2f",
            "#fabd2f",
            "#928374 italic",
        ],
    ),
    (
        "gruvbox-dark-soft",
        "Gruvbox Dark Soft (dark)",
        "#ebdbb2",
        "#665c54",
        [
            "#fb4934",
            "#b8bb26",
            "#d3869b",
            "#fabd2f",
            "#fabd2f",
            "#928374 italic",
        ],
    ),
    (
        "gruvbox-light-hard",
        "Gruvbox Light Hard (light)",
        "#3c3836",
        "#bdae93",
        [
            "#9d0006",
            "#79740e",
            "#8f3f71",
            "#b57614",
            "#b57614",
            "#928374 italic",
        ],
    ),
    (
        "gruvbox-light-medium",
        "Gruvbox Light Medium (light)",
        "#3c3836",
        "#bdae93",
        [
            "#9d0006",
            "#79740e",
            "#8f3f71",
            "#b57614",
            "#b57614",
            "#928374 italic",
        ],
    ),
    (
        "gruvbox-light-soft",
        "Gruvbox Light Soft (light)",
        "#3c3836",
        "#bdae93",
        [
            "#9d0006",
            "#79740e",
            "#8f3f71",
            "#b57614",
            "#b57614",
            "#928374 italic",
        ],
    ),
    (
        "horizon",
        "Horizon (dark)",
        "",
        "#D5D8DA1A",
        [
            "#B877DBE6 normal",
            "#FAB795E6",
            "#F09483E6",
            "#25B0BCE6",
            "#FAC29AE6",
            "#BBBBBB4D italic",
        ],
    ),
    (
        "horizon-bright",
        "Horizon Bright (light)",
        "",
        "#06060C1A",
        [
            "#8A31B9 normal",
            "#F6661E",
            "#DC3318",
            "#1D8991",
            "#F77D26",
            "#33333380 italic",
        ],
    ),
    (
        "houston",
        "Houston (dark)",
        "#eef0f9",
        "#545864",
        [
            "#54b9ff",
            "#ffd493",
            "#ffd493",
            "#00daef",
            "#acafff",
            "#eef0f98f italic",
        ],
    ),
    (
        "kanagawa-dragon",
        "Kanagawa Dragon (dark)",
        "#C5C9C5",
        "#625E5A",
        [
            "#8992A7", "#8A9A7B", "#A292A3", "#8BA4B0", "#8EA4A2", "#737C73",
        ],
    ),
    (
        "kanagawa-lotus",
        "Kanagawa Lotus (light)",
        "#545464",
        "#766B90",
        [
            "#624C83", "#6F894E", "#B35B79", "#4D699B", "#597B75", "#716E61",
        ],
    ),
    (
        "kanagawa-wave",
        "Kanagawa Wave (dark)",
        "#DCD7BA",
        "#54546D",
        [
            "#957FB8", "#98BB6C", "#D27E99", "#7E9CD8", "#7AA89F", "#727169",
        ],
    ),
    (
        "laserwave",
        "LaserWave (dark)",
        "#ffffff",
        "",
        [
            "#a96bc0", "#b4dce7", "#b381c5", "#EB64B9", "#a96bc0", "#91889b",
        ],
    ),
    (
        "light-plus",
        "Light Plus (light)",
        "#000000",
        "",
        [
            "#0000ff", "#a31515", "#098658", "#795E26", "#267f99", "#008000",
        ],
    ),
    (
        "material-theme",
        "Material Theme (dark)",
        "#EEFFFF",
        "#465A64",
        [
            "#89DDFF",
            "#C3E88D",
            "#F78C6C",
            "#82AAFF",
            "#FFCB6B",
            "#546E7A italic",
        ],
    ),
    (
        "material-theme-darker",
        "Material Theme Darker (dark)",
        "#EEFFFF",
        "#424242",
        [
            "#89DDFF",
            "#C3E88D",
            "#F78C6C",
            "#82AAFF",
            "#FFCB6B",
            "#545454 italic",
        ],
    ),
    (
        "material-theme-lighter",
        "Material Theme Lighter (light)",
        "#90A4AE",
        "#CFD8DC",
        [
            "#39ADB5",
            "#91B859",
            "#F76D47",
            "#6182B8",
            "#E2931D",
            "#90A4AE italic",
        ],
    ),
    (
        "material-theme-ocean",
        "Material Theme Ocean (dark)",
        "#babed8",
        "#3B3F5180",
        [
            "#89DDFF",
            "#C3E88D",
            "#F78C6C",
            "#82AAFF",
            "#FFCB6B",
            "#464B5D italic",
        ],
    ),
    (
        "material-theme-palenight",
        "Material Theme Palenight (dark)",
        "#babed8",
        "#3A3F58",
        [
            "#89DDFF",
            "#C3E88D",
            "#F78C6C",
            "#82AAFF",
            "#FFCB6B",
            "#676E95 italic",
        ],
    ),
    (
        "min-dark",
        "Min Dark (dark)",
        "",
        "#727272",
        [
            "#f97583", "#ffab70", "#f8f8f8", "#b392f0", "#b392f0", "#6b737c",
        ],
    ),
    (
        "min-light",
        "Min Light (light)",
        "#212121",
        "#CCC",
        [
            "#D32F2F", "#22863a", "#1976D2", "#6f42c1", "#6f42c1", "#c2c3c5",
        ],
    ),
    (
        "monokai",
        "Monokai (dark)",
        "#f8f8f2",
        "#90908a",
        [
            "#F92672",
            "#E6DB74",
            "#AE81FF",
            "#A6E22E",
            "#A6E22E underline",
            "#88846f",
        ],
    ),
    (
        "night-owl",
        "Night Owl (dark)",
        "#d6deeb",
        "#4b6479",
        [
            "#c792ea",
            "#ecc48d",
            "#F78C6C",
            "#82AAFF italic",
            "#c5e478",
            "#637777 italic",
        ],
    ),
    (
        "night-owl-light",
        "Night Owl Light (light)",
        "#403f53",
        "#90A7B2",
        [
            "#994cc3",
            "#c96765",
            "#aa0982",
            "#4876d6 italic",
            "#4876d6",
            "#989fb1 italic",
        ],
    ),
    (
        "nord",
        "Nord (dark)",
        "#d8dee9",
        "#4c566a",
        [
            "#81A1C1", "#A3BE8C", "#B48EAD", "#88C0D0", "#8FBCBB", "#616E88",
        ],
    ),
    (
        "one-dark-pro",
        "One Dark Pro (dark)",
        "#abb2bf",
        "#495162",
        [
            "#c678dd",
            "#98c379",
            "#d19a66",
            "#61afef",
            "#e5c07b",
            "#7f848e italic",
        ],
    ),
    (
        "one-light",
        "One Light (light)",
        "#383A42",
        "#9D9D9F",
        [
            "#A626A4",
            "#50A14F",
            "#986801",
            "#4078F2",
            "#C18401",
            "#A0A1A7 italic",
        ],
    ),
    (
        "plastic",
        "Plastic (dark)",
        "#A9B2C3",
        "#5F6672",
        [
            "#E06C75",
            "#98C379",
            "#56B6C2",
            "#B57EDC",
            "#E5C07B",
            "#5F6672 italic",
        ],
    ),
    (
        "poimandres",
        "Poimandres (dark)",
        "#a6accd",
        "#767c9d50",
        [
            "#a6accd",
            "#5DE4c7",
            "#5DE4c7",
            "#ADD7FF",
            "#a6accdC0",
            "#767c9dB0 italic",
        ],
    ),
    (
        "red",
        "Red (dark)",
        "#F8F8F8",
        "#ff777788",
        [
            "#f12727ff",
            "#cd8d8dff",
            "#994646ff",
            "#fec758ff",
            "#fec758ff",
            "#e7c0c0ff italic",
        ],
    ),
    (
        "rose-pine",
        "Ros\u{e9} Pine (dark)",
        "#e0def4",
        "#908caa",
        [
            "#31748f",
            "#f6c177",
            "#ebbcba",
            "#ebbcba",
            "#9ccfd8",
            "#6e6a86 italic",
        ],
    ),
    (
        "rose-pine-dawn",
        "Ros\u{e9} Pine Dawn (light)",
        "#575279",
        "#797593",
        [
            "#286983",
            "#ea9d34",
            "#d7827e",
            "#d7827e",
            "#56949f",
            "#9893a5 italic",
        ],
    ),
    (
        "rose-pine-moon",
        "Ros\u{e9} Pine Moon (dark)",
        "#e0def4",
        "#908caa",
        [
            "#3e8fb0",
            "#f6c177",
            "#ea9a97",
            "#ea9a97",
            "#9ccfd8",
            "#6e6a86 italic",
        ],
    ),
    (
        "slack-dark",
        "Slack Dark (dark)",
        "#E6E6E6",
        "",
        [
            "#569cd6", "#ce9178", "#b5cea8", "#DCDCAA", "#4EC9B0", "#6A9955",
        ],
    ),
    (
        "slack-ochin",
        "Slack Ochin (light)",
        "#000",
        "#b9b9b9",
        [
            "#7b30d0",
            "#a44185",
            "#174781",
            "#7eb233",
            "#0444ac",
            "#357b42 italic",
        ],
    ),
    (
        "snazzy-light",
        "Snazzy Light (light)",
        "#565869",
        "#9194A2aa",
        [
            "#F767BB", "#CF9C00", "#FF5C57", "#09A1ED", "#2DAE58", "#ADB1C2",
        ],
    ),
    (
        "solarized-dark",
        "Solarized Dark (dark)",
        "#839496",
        "",
        [
            "#859900",
            "#2AA198",
            "#D33682",
            "#268BD2",
            "#CB4B16",
            "#586E75 italic",
        ],
    ),
    (
        "solarized-light",
        "Solarized Light (light)",
        "#657B83",
        "",
        [
            "#859900",
            "#2AA198",
            "#D33682",
            "#268BD2",
            "#CB4B16",
            "#93A1A1 italic",
        ],
    ),
    (
        "synthwave-84",
        "Synthwave '84 (dark)",
        "",
        "#ffffff73",
        [
            "#fede5d",
            "#ff8b39",
            "#f97e72",
            "#36f9f6",
            "#fe4450",
            "#848bbd italic",
        ],
    ),
    (
        "tokyo-night",
        "Tokyo Night (dark)",
        "#a9b1d6",
        "#363b54",
        [
            "#bb9af7",
            "#9ece6a",
            "#ff9e64",
            "#7aa2f7",
            "#c0caf5",
            "#51597d italic",
        ],
    ),
    (
        "vesper",
        "Vesper (dark)",
        "#FFF",
        "#505050",
        [
            "#A0A0A0",
            "#99FFE4",
            "#FFC799",
            "#FFC799",
            "#FFC799",
            "#8b8b8b94",
        ],
    ),
    (
        "vitesse-black",
        "Vitesse Black (dark)",
        "#dbd7cacc",
        "#dedcd550",
        [
            "#4d9375",
            "#c98a7d",
            "#4C9A91",
            "#80a665",
            "#5DA994",
            "#758575dd",
        ],
    ),
    (
        "vitesse-dark",
        "Vitesse Dark (dark)",
        "#dbd7caee",
        "#dedcd550",
        [
            "#4d9375",
            "#c98a7d",
            "#4C9A91",
            "#80a665",
            "#5DA994",
            "#758575dd",
        ],
    ),
    (
        "vitesse-light",
        "Vitesse Light (light)",
        "#393a34",
        "#393a3450",
        [
            "#1e754f", "#b56959", "#2f798a", "#59873a", "#2e8f82", "#a0ada0",
        ],
    ),
];

pub(super) fn find_code_preset(
    id: &str,
) -> Option<&'static (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    [&'static str; 6],
)> {
    CODE_PRESETS.iter().find(|entry| entry.0 == id)
}

pub(super) fn is_code_preset(id: &str) -> bool {
    find_code_preset(id).is_some()
}

pub(super) fn code_choices_json() -> Vec<Value> {
    CODE_PRESETS
        .iter()
        .map(|(value, label, _, _, _)| json!({ "value": value, "label": label }))
        .collect()
}

pub(super) struct SanitizedCodeTheme {
    pub fg: Option<String>,
    pub gutter: Option<String>,
    pub roles: [Option<String>; 6],
}

/// Sanitizes a package code `.json` payload (colors-only, matching
/// `src/shared/code-contrast.ts::sanitizePackageCodeTheme` + `theme-scopes.ts::syntaxRoles`).
pub(super) fn sanitize_package_code_theme(raw: &Value) -> Option<SanitizedCodeTheme> {
    let obj = raw.as_object()?;
    let colors_map = obj.get("colors").and_then(Value::as_object);
    let mut fg = colors_map
        .and_then(|c| c.get("editor.foreground"))
        .and_then(Value::as_str)
        .filter(|s| parse_color(s).is_some())
        .map(|s| s.trim().to_owned());
    let gutter = colors_map
        .and_then(|c| c.get("editorLineNumber.foreground"))
        .and_then(Value::as_str)
        .filter(|s| parse_color(s).is_some())
        .map(|s| s.trim().to_owned());

    let mut rules: HashMap<String, String> = HashMap::new();
    let raw_rules = obj
        .get("tokenColors")
        .or_else(|| obj.get("settings"))
        .and_then(Value::as_array);
    if let Some(arr) = raw_rules {
        for entry in arr {
            let Some(eobj) = entry.as_object() else {
                continue;
            };
            let Some(sobj) = eobj.get("settings").and_then(Value::as_object) else {
                continue;
            };
            let Some(raw_fg) = sobj.get("foreground").and_then(Value::as_str) else {
                continue;
            };
            if parse_color(raw_fg).is_none() {
                continue;
            }
            let color = raw_fg.trim().to_owned();
            let scopes: Vec<&str> = match eobj.get("scope") {
                Some(Value::String(s)) => {
                    let t = s.trim();
                    if t.is_empty() {
                        Vec::new()
                    } else {
                        t.split(',').collect()
                    }
                }
                Some(Value::Array(items)) => items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect(),
                _ => Vec::new(),
            };
            if scopes.is_empty() {
                if fg.is_none() {
                    fg = Some(color);
                }
                continue;
            }
            for selector in scopes {
                let key = selector.trim();
                if key.is_empty() || key.contains(' ') {
                    continue;
                }
                rules.insert(key.to_owned(), color.clone());
            }
        }
    }

    let mut roles: [Option<String>; 6] = Default::default();
    for (idx, names) in SCOPES.iter().enumerate() {
        for &name in *names {
            let mut found = None;
            let mut end = name.len();
            while end > 0 {
                if let Some(hit) = rules.get(&name[..end]) {
                    found = Some(hit.clone());
                    break;
                }
                match name[..end].rfind('.') {
                    Some(dot) => end = dot,
                    None => break,
                }
            }
            if found.is_some() {
                roles[idx] = found;
                break;
            }
        }
    }

    Some(SanitizedCodeTheme { fg, gutter, roles })
}
