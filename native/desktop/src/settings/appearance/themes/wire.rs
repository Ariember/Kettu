//! Native theme resource wire format. Assets are transactionally staged before
//! any of the palette, font, image or sound consumers switch to a new package.
use super::*;
use crate::base64::decode_base64;

const MIB: usize = 1024 * 1024;
const MAX_FILES: usize = 5 * 500;
const MAX_BYTES: usize = 5 * 25 * MIB;

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Manifest {
    pub generation: u64,
    pub chosen: String,
    pub name: String,
    pub mix: Mix,
    pub pinned: Option<String>,
    pub fallback: bool,
    pub safe_mode: Option<super::recovery::Reason>,
    pub installed: Vec<Entry>,
    pub code_choices: Vec<Choice>,
    pub failed_count: usize,
    pub unsupported: Vec<String>,
    pub fonts: Fonts,
    pub sounds: SoundIds,
    pub light: Variant,
    pub dark: Variant,
    pub asset_count: usize,
    pub listing: Option<ListingMeta>,
}

#[derive(Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct ListingMeta {
    pub id: String,
    pub version: String,
    #[allow(dead_code)]
    pub handle: Option<String>,
    #[allow(dead_code)]
    pub official: bool,
    pub preview_source: String,
    #[allow(dead_code)]
    pub modes: Vec<String>,
    pub parts: Vec<String>,
    pub has_css: bool,
    pub has_components: bool,
    pub contrast_light: usize,
    pub contrast_dark: usize,
    pub compatibility_issue: Option<String>,
    pub required_version: Option<String>,
    pub compatibility_detail: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct ThemeInspection {
    pub source: String,
    pub url: Option<String>,
    pub repo: Option<String>,
    #[serde(rename = "ref")]
    #[allow(dead_code)]
    pub ref_name: Option<String>,
    pub subpath: Option<String>,
    pub label: Option<String>,
    pub compatible: bool,
    pub issue: Option<String>,
    pub required_version: Option<String>,
    pub detail: Option<String>,
    pub name: Option<String>,
    pub version: Option<String>,
    pub format: Option<u8>,
    pub modes: Vec<String>,
    pub parts: Vec<String>,
    pub has_css: bool,
    pub has_components: bool,
    #[allow(dead_code)]
    pub components_count: usize,
    pub component_problems_count: usize,
    pub contrast_light: usize,
    pub contrast_dark: usize,
    pub unsupported: Vec<String>,
    pub conflict_with: Option<String>,
    pub same_source: bool,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Mix {
    pub backgrounds: String,
    pub file_icons: String,
    pub sounds: String,
    pub code: String,
    pub app_icon: bool,
    pub tray_icon: bool,
}

impl Mix {
    pub(super) fn follows(&self, raw: &Value) -> bool {
        let choice = |key: &str| match raw.get(key).and_then(Value::as_str) {
            Some("kettu") => "builtin",
            Some(id) => id,
            None => "theme",
        };
        self.backgrounds == choice("backgrounds")
            && self.file_icons == choice("fileIcons")
            && self.sounds == choice("sounds")
            && self.code == choice("code")
            && self.app_icon == (raw["appIcon"] == true)
            && self.tray_icon == (raw["trayIcon"] == true)
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Entry {
    pub id: String,
    pub name: String,
    pub author: Option<String>,
    pub license: Option<String>,
    pub version: Option<String>,
    pub description: Option<String>,
    pub source: String,
    pub plugin: Option<String>,
    pub plugin_id: Option<String>,
    pub repo: Option<String>,
    pub badges: Vec<String>,
    pub contrast: Vec<Contrast>,
    pub contrast_count: usize,
    pub listing_id: Option<String>,
    pub listing_version: Option<String>,
    pub pinned: Option<String>,
    pub light: BTreeMap<String, u32>,
    pub dark: BTreeMap<String, u32>,
    pub parts: Vec<String>,
    pub icons: bool,
    pub tweaked: bool,
    pub has_css: bool,
    #[allow(dead_code)]
    pub package_css: bool,
    pub has_components: bool,
    #[allow(dead_code)]
    pub components_count: usize,
    #[allow(dead_code)]
    pub component_problems_count: usize,
    pub editor: super::manager::Editor,
    pub options: Vec<OptionRow>,
}

#[derive(Deserialize)]
pub(super) struct Contrast {
    pub mode: String,
    pub fg: String,
    pub bg: String,
    pub ratio: f64,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct OptionRow {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub label: String,
    pub description: String,
    pub value: Value,
    pub default: Value,
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub unit: Option<String>,
    pub choices: Vec<Choice>,
}

#[derive(Clone, Deserialize)]
pub(super) struct Choice {
    pub value: String,
    pub label: String,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Fonts {
    pub ui: Option<String>,
    pub prose: Option<String>,
    pub code: Option<String>,
    pub heading: Option<String>,
    pub faces: Vec<Face>,
}

#[derive(Deserialize)]
pub(super) struct Face {
    pub family: String,
    pub id: Option<u32>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Variant {
    pub reduce_motion: bool,
    pub cursor: Option<String>,
    pub contrast: Vec<Contrast>,
    pub contrast_count: usize,
    pub darken: Vec<String>,
    pub cover: Option<u32>,
    pub colors: BTreeMap<String, u32>,
    pub values: BTreeMap<String, f32>,
    pub backgrounds: BTreeMap<String, Picture>,
    pub app: Option<u32>,
    pub tray: Option<u32>,
    pub ui: BTreeMap<String, u32>,
    pub files: BTreeMap<String, u32>,
    pub folders: BTreeMap<String, u32>,
    pub code: Option<String>,
    pub syntax: BTreeMap<String, super::syntax::Rule>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Picture {
    pub id: u32,
    pub fit: String,
    pub position: String,
    pub overlay: Option<u32>,
    pub overlay_opacity: f32,
    pub opacity: f32,
    pub blur: f32,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct SoundIds {
    pub approval: Option<u32>,
    pub turn_ended: Option<u32>,
    pub bot: Option<u32>,
    pub subtask: Option<u32>,
    pub error: Option<u32>,
}

impl SoundIds {
    pub fn get(&self, scenario: Scenario) -> Option<u32> {
        match scenario {
            Scenario::Approval => self.approval,
            Scenario::TurnEnded => self.turn_ended,
            Scenario::Bot => self.bot,
            Scenario::Subtask => self.subtask,
            Scenario::Error => self.error,
        }
    }
}

#[derive(Default)]
pub(super) struct Package {
    pub manifest: Manifest,
    pub typefaces: super::typeface::Typefaces,
    pub art: super::art::Artwork,
    pub bytes: BTreeMap<u32, Arc<[u8]>>,
    pub mime: BTreeMap<u32, String>,
    pub size: usize,
}

#[derive(Deserialize)]
struct Resource {
    id: u32,
    mime: String,
    bytes: String,
}

#[derive(Deserialize)]
pub(super) struct ResourcePage {
    generation: u64,
    offset: usize,
    next: Option<usize>,
    resources: Vec<Resource>,
}

fn limit(mime: &str) -> Option<usize> {
    Some(match mime {
        "image/png" | "image/jpeg" | "image/webp" | "image/gif" => 5 * MIB,
        "font/ttf" | "font/otf" | "font/woff2" => 4 * MIB,
        "audio/wav" | "audio/ogg" | "audio/flac" | "audio/mpeg" | "audio/mp4" => 2 * MIB,
        "image/svg+xml" | "application/json" => 512 * 1024,
        _ => return None,
    })
}

impl Package {
    pub(super) fn start(data: Value) -> Option<Self> {
        let mut manifest: Manifest = serde_json::from_value(data).ok()?;
        if manifest.generation == 0
            || manifest.chosen.is_empty()
            || manifest.name.is_empty()
            || manifest.asset_count > MAX_FILES
            || !manifest.installed.iter().any(|row| row.id == "kettu")
        {
            return None;
        }
        // The recovery surface accepts no artwork, sounds, palettes or font
        // overrides, even if an older host included them in its projection.
        if manifest.safe_mode.is_some() {
            manifest = Manifest {
                generation: manifest.generation,
                chosen: manifest.chosen,
                mix: manifest.mix,
                name: "Kettu".into(),
                safe_mode: manifest.safe_mode,
                ..Default::default()
            };
        }
        Some(Self {
            manifest,
            ..Default::default()
        })
    }

    pub(super) fn variant(&self, dark: bool) -> &Variant {
        if dark {
            &self.manifest.dark
        } else {
            &self.manifest.light
        }
    }

    pub(super) fn append(&mut self, page: ResourcePage) -> Option<()> {
        let count = self.manifest.asset_count;
        let end = page.offset.checked_add(page.resources.len())?;
        if self.manifest.generation != page.generation
            || page.offset != self.bytes.len()
            || end > count
            || page.resources.is_empty()
            || page.resources.len() > 32
            || page.next != (end < count).then_some(end)
        {
            return None;
        }
        for (index, resource) in page.resources.into_iter().enumerate() {
            if resource.id as usize != page.offset + index {
                return None;
            }
            let bytes = decode_base64(&resource.bytes, limit(&resource.mime)?)?;
            self.size = self.size.checked_add(bytes.len())?;
            if bytes.is_empty() || self.size > MAX_BYTES {
                return None;
            }
            self.bytes.insert(resource.id, Arc::from(bytes));
            self.mime.insert(resource.id, resource.mime);
        }
        Some(())
    }

    pub(super) fn sound(&self, scenario: Scenario) -> Option<Arc<[u8]>> {
        let id = self.manifest.sounds.get(scenario)?;
        if !self.mime.get(&id)?.starts_with("audio/") {
            return None;
        }
        let bytes = self.bytes.get(&id)?;
        (!bytes.is_empty() && bytes.len() <= 2 * MIB).then(|| bytes.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base64::encode_base64;

    fn package() -> Package {
        Package::start(json!({"generation":7,"name":"Glass","chosen":"glass",
            "installed":[{"id":"kettu"},{"id":"glass"}],"assetCount":2,
            "sounds":{"turnEnded":0,"approval":0,"error":1}}))
        .unwrap()
    }

    fn page(generation: u64, offset: usize, next: Option<usize>, mime: &str) -> ResourcePage {
        ResourcePage {
            generation,
            offset,
            next,
            resources: vec![Resource {
                id: offset as u32,
                mime: mime.to_owned(),
                bytes: encode_base64(b"fixture"),
            }],
        }
    }

    #[test]
    fn staged_resources_are_ordered_typed_and_scoped_to_one_generation() {
        let mut p = package();
        assert!(p.append(page(8, 0, Some(1), "audio/wav")).is_none());
        assert!(p.append(page(7, 1, None, "image/png")).is_none());
        assert!(p.append(page(7, 0, None, "audio/wav")).is_none());
        assert!(p.append(page(7, 0, Some(1), "text/css")).is_none());
        assert!(p.bytes.is_empty());
        p.append(page(7, 0, Some(1), "audio/wav")).unwrap();
        assert!(p.append(page(7, 0, Some(1), "audio/wav")).is_none());
        p.append(page(7, 1, None, "image/png")).unwrap();
        assert_eq!(p.manifest.asset_count, p.bytes.len());
        assert!(p.sound(Scenario::Error).is_none());
        assert!(p.sound(Scenario::Bot).is_none());
        let playing = p.sound(Scenario::TurnEnded).unwrap();
        assert!(Arc::ptr_eq(&playing, &p.sound(Scenario::Approval).unwrap()));
        drop(p);
        assert_eq!(playing.as_ref(), b"fixture");
    }

    #[test]
    fn listing_preview_manifest_parses_cover_and_metadata() {
        let pkg = Package::start(json!({
            "generation": 4,
            "chosen": "themeaaa23",
            "name": "Atelier",
            "installed": [{"id": "kettu", "name": "Kettu", "source": "builtin"}],
            "assetCount": 1,
            "light": {"cover": 0, "colors": {"bg-app": 0xffffffffu32}},
            "dark": {"colors": {"bg-app": 0x111827ffu32}},
            "listing": {
                "id": "themeaaa23",
                "version": "1.2.0",
                "handle": "kettu",
                "official": true,
                "previewSource": "package",
                "modes": ["light", "dark"],
                "parts": ["colors", "background", "css"],
                "hasCss": true,
                "hasComponents": true,
                "contrastLight": 1,
                "contrastDark": 0,
                "compatibilityIssue": "newer-kettu",
                "requiredVersion": "0.9.0",
                "compatibilityDetail": "theme.json"
            }
        }))
        .unwrap();
        assert_eq!(pkg.manifest.light.cover, Some(0));
        let meta = pkg.manifest.listing.as_ref().unwrap();
        assert_eq!(meta.id, "themeaaa23");
        assert_eq!(meta.preview_source, "package");
        assert!(meta.has_css);
        assert!(meta.has_components);
        assert_eq!(meta.contrast_light, 1);
        assert_eq!(meta.compatibility_issue.as_deref(), Some("newer-kettu"));
        assert_eq!(meta.required_version.as_deref(), Some("0.9.0"));
        assert_eq!(meta.compatibility_detail.as_deref(), Some("theme.json"));
    }

    #[test]
    fn theme_inspection_parses_github_compatibility_and_newer_kettu_errors() {
        let ok: ThemeInspection = serde_json::from_value(json!({
            "source": "github",
            "url": "https://github.com/acme/aurora",
            "repo": "acme/aurora",
            "compatible": true,
            "name": "Aurora",
            "version": "1.0.0",
            "format": 2,
            "modes": ["light", "dark"],
            "parts": ["colors", "css"],
            "hasCss": true,
            "hasComponents": true,
            "componentsCount": 2,
            "componentProblemsCount": 0,
            "contrastLight": 0,
            "contrastDark": 1,
            "unsupported": ["htmlComponents"],
            "conflictWith": "Aurora",
            "sameSource": false
        }))
        .unwrap();
        assert!(ok.compatible);
        assert_eq!(ok.repo.as_deref(), Some("acme/aurora"));
        assert!(ok.has_components);
        assert_eq!(ok.conflict_with.as_deref(), Some("Aurora"));

        let newer: ThemeInspection = serde_json::from_value(json!({
            "source": "local",
            "label": "future.json",
            "compatible": false,
            "issue": "newer-kettu",
            "requiredVersion": "0.9.0",
            "detail": "assets/bg.png"
        }))
        .unwrap();
        assert!(!newer.compatible);
        assert_eq!(newer.detail.as_deref(), Some("assets/bg.png"));
        assert_eq!(newer.issue.as_deref(), Some("newer-kettu"));
        assert_eq!(newer.required_version.as_deref(), Some("0.9.0"));
    }
}
