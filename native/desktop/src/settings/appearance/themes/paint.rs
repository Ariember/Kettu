//! The built-in palette is compiled by assets.mjs. Recompute only colors
//! derived from an override, including alpha-aware sRGB mixes. No stylesheet
//! parser, remote reference, or user-supplied expression runs in the client.
use super::pack::Pack;
use super::*;
use crate::ui::agents;
use gpui::RenderImage;
use std::{cell::RefCell, collections::HashMap, sync::OnceLock};

#[derive(Deserialize)]
#[serde(untagged)]
enum Recipe {
    Color(u32),
    Alias(String),
    Mix(Box<(Recipe, Recipe, f32)>),
}

type Palette = HashMap<String, u32>;
type Recipes = HashMap<String, [Recipe; 2]>;
static RECIPES: OnceLock<Recipes> = OnceLock::new();
#[derive(Default)]
struct Surface {
    palette: Palette,
    heading: Option<&'static str>,
    custom: bool,
    icons: Pack,
    // Keep protected controls on their own copy of the built-in palette.
    agents: [agents::Cache; 2],
    values: HashMap<String, f32>,
    syntax: BTreeMap<String, super::syntax::Rule>,
}

thread_local! {
    // A single desktop profile owns the local and remote windows. The latter
    // never ingest a remote host's resources or appearance preferences.
    static ACTIVE: RefCell<[Surface;2]>=RefCell::new(Default::default());
    static DARK: std::cell::Cell<bool>=const {std::cell::Cell::new(false)};
    static PROTECTED:std::cell::Cell<bool>=const {std::cell::Cell::new(false)};
    static TRUST_LOOK:std::cell::Cell<bool>=const {std::cell::Cell::new(false)};
}

/// Evaluate theme recovery and preview chrome against the built-in palette
/// unconditionally, even when `trustInKettuLook` is off.
pub(crate) fn always_protected<R>(build: impl FnOnce() -> R) -> R {
    struct Scope(bool);
    impl Drop for Scope {
        fn drop(&mut self) {
            PROTECTED.set(self.0)
        }
    }
    let _scope = Scope(PROTECTED.replace(true));
    build()
}

/// Evaluate approval, sign-in and security surfaces against the built-in
/// palette when `trustInKettuLook` is enabled; otherwise let the active theme
/// style them while Kettu keeps ownership of their copy and controls.
pub(crate) fn protected<R>(build: impl FnOnce() -> R) -> R {
    if TRUST_LOOK.get() {
        always_protected(build)
    } else {
        build()
    }
}

pub(crate) fn secure_dialog(build: impl FnOnce() -> Option<Div>) -> Option<Div> {
    protected(|| {
        build().map(|dialog| dialog.when(TRUST_LOOK.get() && custom(), |d| d.font_family("Inter")))
    })
}

pub(crate) fn custom() -> bool {
    ACTIVE.with_borrow(|s| s[usize::from(DARK.get())].custom)
}

fn mix(a: u32, b: u32, weight: f32) -> u32 {
    let a = a.to_be_bytes();
    let b = b.to_be_bytes();
    let left = f32::from(a[3]) * weight;
    let right = f32::from(b[3]) * (1. - weight);
    let alpha = left + right;
    if alpha <= 0. {
        return 0;
    }
    let channel =
        |i: usize| ((f32::from(a[i]) * left + f32::from(b[i]) * right) / alpha).round() as u8;
    u32::from_be_bytes([channel(0), channel(1), channel(2), alpha.round() as u8])
}

fn resolve(
    recipe: &Recipe,
    mode: usize,
    rules: &Recipes,
    colors: &Palette,
    depth: u8,
) -> Option<(u32, bool)> {
    if depth > 24 {
        return None;
    }
    match recipe {
        Recipe::Color(v) => Some((*v, false)),
        Recipe::Alias(key) => {
            if let Some(value) = colors.get(key) {
                Some((*value, true))
            } else {
                resolve(&rules.get(key)?[mode], mode, rules, colors, depth + 1)
            }
        }
        Recipe::Mix(items) => {
            let (a, changed_a) = resolve(&items.0, mode, rules, colors, depth + 1)?;
            let (b, changed_b) = resolve(&items.1, mode, rules, colors, depth + 1)?;
            Some((mix(a, b, items.2), changed_a || changed_b))
        }
    }
}

fn palette(colors: &BTreeMap<String, u32>, mode: usize) -> Palette {
    if colors.is_empty() {
        return Palette::new();
    }
    let rules = RECIPES.get_or_init(|| {
        serde_json::from_str(include_str!(concat!(env!("OUT_DIR"), "/theme-colors.json")))
            .expect("invalid bundled color map")
    });
    let mut overrides: Palette = colors.iter().map(|(id, v)| (id.clone(), *v)).collect();
    for (name, recipe) in rules {
        if !overrides.contains_key(name)
            && let Some((value, true)) = resolve(&recipe[mode], mode, rules, &overrides, 0)
        {
            overrides.insert(name.clone(), value);
        }
    }
    overrides
}

pub(super) fn install(package: &Package) {
    let surfaces = [false, true].map(|dark| {
        let variant = package.variant(dark);
        let palette = palette(&variant.colors, usize::from(dark));
        let icons = Pack::new(package, dark);
        let values = variant
            .values
            .iter()
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        let manifest = &package.manifest;
        let custom = manifest.safe_mode.is_none()
            && !manifest.fallback
            && ((!manifest.chosen.is_empty() && manifest.chosen != "kettu")
                || manifest
                    .installed
                    .iter()
                    .any(|row| row.id == "kettu" && row.tweaked));
        Surface {
            palette,
            icons,
            agents: Default::default(),
            values,
            custom,
            heading: package.face("heading"),
            syntax: variant.syntax.clone(),
        }
    });
    ACTIVE.with(|slot| slot.replace(surfaces));
}

pub(super) fn mode(dark: bool) {
    DARK.set(dark)
}

pub(super) fn trust_look(enabled: bool) {
    TRUST_LOOK.set(enabled)
}

pub(super) fn syntax(dark: bool, key: &str) -> Option<super::syntax::Rule> {
    if PROTECTED.get() {
        return None;
    }
    ACTIVE.with_borrow(|s| s[usize::from(dark)].syntax.get(key).copied())
}

pub(crate) fn heading() -> Option<&'static str> {
    if PROTECTED.get() {
        return None;
    }
    ACTIVE.with_borrow(|s| s[usize::from(DARK.get())].heading)
}

pub(crate) fn color(name: &str, dark: bool) -> Option<u32> {
    if PROTECTED.get() {
        return None;
    }
    ACTIVE.with_borrow(|s| s[usize::from(dark)].palette.get(name).copied())
}

pub(crate) fn ui_icon(name: &str) -> Option<Arc<RenderImage>> {
    if PROTECTED.get() {
        return None;
    }
    ACTIVE.with_borrow(|s| s[usize::from(DARK.get())].icons.ui.get(name).cloned())
}

pub(crate) fn agent_icon(name: &'static str, size: f32) -> Option<gpui::ImageSource> {
    let mark = agents::by_glyph(name)?;
    let dark = DARK.get();
    ACTIVE.with_borrow(|s| {
        let cache = &s[usize::from(dark)].agents[usize::from(PROTECTED.get())];
        Some(cache.source(mark, size, dark))
    })
}

pub(crate) fn file_icon(path: &str, folder: bool, open: bool) -> Option<Arc<RenderImage>> {
    if PROTECTED.get() {
        return None;
    }
    ACTIVE.with_borrow(|s| s[usize::from(DARK.get())].icons.resolve(path, folder, open))
}

pub(crate) fn radius(name: &str, fallback: f32) -> f32 {
    if PROTECTED.get() {
        return fallback;
    }
    ACTIVE
        .with_borrow(|s| s[usize::from(DARK.get())].values.get(name).copied())
        .filter(|v| v.is_finite())
        .unwrap_or(fallback)
        .clamp(0., 64.)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn component_slots_respect_mode_and_protected_surfaces() {
        let mut package = Package::default();
        package
            .manifest
            .dark
            .values
            .insert("switch-radius".into(), 0.);
        package
            .manifest
            .light
            .values
            .insert("switch-radius".into(), 4.);
        install(&package);
        mode(false);
        trust_look(false);
        assert_eq!(radius("switch-radius", 6.), 4.);
        mode(true);
        assert_eq!(radius("switch-radius", 6.), 0.);
        // Theme recovery surfaces stay isolated even with trustInKettuLook off.
        assert_eq!(always_protected(|| radius("switch-radius", 6.)), 6.);
        // Trust surfaces follow the active theme when trustInKettuLook is off.
        assert_eq!(protected(|| radius("switch-radius", 6.)), 0.);
        // Turning trustInKettuLook on isolates trust surfaces to built-in tokens.
        trust_look(true);
        assert_eq!(protected(|| radius("switch-radius", 6.)), 6.);
        assert_eq!(radius("switch-radius", 6.), 0.);
        trust_look(false);
        install(&Package::default());
        mode(false);
        assert_eq!(radius("switch-radius", 6.), 6.);
    }

    #[test]
    fn palette_recipes_resolve_aliases_mixes_and_alpha() {
        assert_eq!(mix(0x112233ff, 0, 0.5), 0x11223380);
        assert_eq!(mix(0xff0000ff, 0x0000ffff, 0.5), 0x800080ff);
        let colors = BTreeMap::from([
            ("text-primary".into(), 0x123456ff),
            ("bg-app".into(), 0x102030ff),
        ]);
        for mode in [0, 1] {
            let overrides = palette(&colors, mode);
            assert_eq!(overrides["text-primary"], 0x123456ff);
            assert_eq!(overrides["bg-app"], 0x102030ff);
            assert!(overrides.len() > colors.len());
            assert!(palette(&BTreeMap::default(), mode).is_empty());
        }
    }
}
