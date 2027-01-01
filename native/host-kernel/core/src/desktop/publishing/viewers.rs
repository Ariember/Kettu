//! Typed artifact viewer HTML generation, fenced code language detection,
//! and viewer asset providers (`_kettu/viewer/*`).
//!
//! Mirrors `src/shared/artifact-types.ts`, `src/shared/artifact-document.ts`
//! (`fenceLanguages`), and `src/host-services/sharing/content-files.ts` (`viewerOf`).

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;
use unicode_normalization::UnicodeNormalization;

use crate::desktop::account::store::{is_regular_single_link_file, is_symlink_or_reparse};

use super::auto::with_meta;
use super::kettu::PageFile;
use super::store::SharingFailure;

pub const ARTIFACT_ENTRY: &str = "index.html";
pub const ARTIFACT_RESERVED: &str = "_kettu";
pub const VIEWER_PREFIX: &str = "_kettu/viewer/";
pub const VIEWER_CONFIG_ID: &str = "kettu-viewer";

const MAX_VIEWER_FILE_BYTES: usize = 20 * 1024 * 1024;
const MAX_VIEWER_PARTS_BYTES: u64 = 1024 * 1024;
const MAX_VIEWER_ASSETS: usize = 256;

/// Supported publishing locales matching `src/shared/locale.ts`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PublishLocale {
    #[default]
    En,
    ZhCn,
}

impl PublishLocale {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::ZhCn => "zh-CN",
        }
    }

    pub fn parse(raw: &str) -> Self {
        if raw.trim().to_ascii_lowercase().starts_with("zh") {
            Self::ZhCn
        } else {
            Self::En
        }
    }

    /// Reads the configured desktop UI language from raw `settings.json`, falling back to `en`.
    pub fn from_settings(raw_settings: &Value) -> Self {
        for ptr in ["/general/language", "/language", "/appearance/language"] {
            if let Some(tag) = raw_settings.pointer(ptr).and_then(Value::as_str) {
                if tag.eq_ignore_ascii_case("system") {
                    continue;
                }
                return Self::parse(tag);
            }
        }
        Self::En
    }
}

/// Built-in typed artifact kinds matching `ARTIFACT_TYPES` in `src/shared/artifact-types.ts`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ArtifactTypeName {
    Document,
    Slides,
    Sheet,
    Diagram,
}

impl ArtifactTypeName {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "document" => Some(Self::Document),
            "slides" => Some(Self::Slides),
            "sheet" => Some(Self::Sheet),
            "diagram" => Some(Self::Diagram),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Document => "document",
            Self::Slides => "slides",
            Self::Sheet => "sheet",
            Self::Diagram => "diagram",
        }
    }

    pub fn content_entry(self) -> &'static str {
        match self {
            Self::Document => "document.md",
            Self::Slides => "slides.json",
            Self::Sheet => "workbook.json",
            Self::Diagram => "diagram.json",
        }
    }

    pub fn viewer_entry(self, format: u64) -> Option<&'static str> {
        if format != 1 {
            return None;
        }
        Some(self.as_str())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArtifactTypeInfo {
    pub name: ArtifactTypeName,
    pub format: u64,
}

#[derive(Serialize)]
struct ViewerConfig<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    format: u64,
    version: u64,
    entry: &'a str,
    locale: &'a str,
}

/// Generates the viewer entry HTML served at `index.html` for a typed artifact,
/// matching `viewerPage()` in `src/shared/artifact-types.ts`.
pub fn viewer_page(
    type_info: &ArtifactTypeInfo,
    version: u64,
    locale: PublishLocale,
    base: &str,
) -> Option<String> {
    let name = type_info.name.viewer_entry(type_info.format)?;
    if !is_valid_viewer_base(base) || version < 1 {
        return None;
    }
    let config = ViewerConfig {
        kind: type_info.name.as_str(),
        format: type_info.format,
        version,
        entry: type_info.name.content_entry(),
        locale: locale.as_str(),
    };
    let config_json = serde_json::to_string(&config).ok()?;
    let asset = format!("{base}{VIEWER_PREFIX}{name}");
    Some(format!(
        "<!doctype html><html lang=\"{lang}\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <link rel=\"stylesheet\" href=\"{asset}.css\">\
         <script type=\"application/json\" id=\"{VIEWER_CONFIG_ID}\">{config_json}</script>\
         <script type=\"module\" src=\"{asset}.js\"></script>\
         </head><body><div id=\"root\"></div></body></html>",
        lang = locale.as_str(),
    ))
}

fn is_valid_viewer_base(base: &str) -> bool {
    let mut rest = base;
    while let Some(next) = rest.strip_prefix("../") {
        rest = next;
    }
    rest.is_empty()
}

/// Extracts unique lowercased code fence languages from Markdown in source order,
/// matching `fenceLanguages()` in `src/shared/artifact-document.ts`.
pub fn fence_languages(markdown: &str) -> Vec<String> {
    let mut languages = Vec::new();
    let mut seen = HashSet::new();
    let mut active_fence: Option<(u8, usize)> = None;

    for raw_line in markdown.lines() {
        let mut line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        // Strip blockquote prefixes so fenced blocks inside quotes are still scanned.
        loop {
            let trimmed = strip_up_to_3_spaces(line);
            if let Some(after) = trimmed.strip_prefix('>') {
                line = after.strip_prefix(' ').unwrap_or(after);
            } else {
                break;
            }
        }
        let body = strip_up_to_3_spaces(line);
        let bytes = body.as_bytes();

        if let Some((fence_ch, fence_len)) = active_fence {
            let run = bytes.iter().take_while(|&&b| b == fence_ch).count();
            if run >= fence_len && body[run..].bytes().all(|b| b == b' ' || b == b'\t') {
                active_fence = None;
            }
            continue;
        }

        let Some(&first) = bytes.first() else {
            continue;
        };
        if first != b'`' && first != b'~' {
            continue;
        }
        let run = bytes.iter().take_while(|&&b| b == first).count();
        if run < 3 {
            continue;
        }
        let info = &body[run..];
        if first == b'`' && info.as_bytes().contains(&b'`') {
            continue;
        }
        active_fence = Some((first, run));
        if let Some(lang) = info.split_whitespace().next() {
            let lower = lang.to_ascii_lowercase();
            if !lower.is_empty() && seen.insert(lower.clone()) {
                languages.push(lower);
            }
        }
    }
    languages
}

fn strip_up_to_3_spaces(line: &str) -> &str {
    let mut count = 0usize;
    for &b in line.as_bytes() {
        if b == b' ' && count < 3 {
            count += 1;
        } else {
            break;
        }
    }
    &line[count..]
}

/// One viewer bundle asset relative to `_kettu/viewer/` (e.g. `document.js`, `chunks/shared.js`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewerAsset {
    pub path: String,
    pub bytes: Vec<u8>,
}

/// Supplies built viewer bundle files for typed artifacts (`document`, `slides`, `sheet`, `diagram`).
///
/// Desktop can wire either [`DiskViewerAssets`] (pointing to a packaged `viewers/` folder) or
/// [`StaticViewerAssets`] / a custom embedded provider using `include_bytes!`.
pub trait ViewerAssetsProvider: Send + Sync {
    fn viewer_files(
        &self,
        kind: ArtifactTypeName,
        languages: &[String],
    ) -> Result<Vec<ViewerAsset>, SharingFailure>;
}

/// Validates a relative path under `_kettu/viewer/`.
pub fn validate_viewer_asset_path(path: &str) -> bool {
    if path.is_empty() || path.encode_utf16().count() > 256 || path.starts_with('/') {
        return false;
    }
    if path.starts_with(ARTIFACT_RESERVED) || path.ends_with(".map") {
        return false;
    }
    for ch in path.chars() {
        let c = ch as u32;
        if c < 0x20 || c == 0x7f || matches!(ch, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            return false;
        }
    }
    for seg in path.split('/') {
        if seg.is_empty()
            || seg == "."
            || seg == ".."
            || seg.starts_with('.')
            || seg.ends_with('.')
            || seg.ends_with(' ')
        {
            return false;
        }
    }
    true
}

/// Assembles the viewer HTML (`index.html` with CSP/noindex) and all `_kettu/viewer/*` assets
/// for a typed artifact. Refuses to publish when viewer HTML or viewer assets are missing.
pub fn build_viewer_bundle(
    type_info: &ArtifactTypeInfo,
    version: u64,
    locale: PublishLocale,
    languages: &[String],
    provider: Option<&dyn ViewerAssetsProvider>,
) -> Result<Vec<PageFile>, SharingFailure> {
    let Some(page_html) = viewer_page(type_info, version, locale, "") else {
        return Err(SharingFailure::Failed);
    };
    let Some(provider) = provider else {
        return Err(SharingFailure::Failed);
    };
    let assets = provider.viewer_files(type_info.name, languages)?;
    if assets.is_empty() || assets.len() > MAX_VIEWER_ASSETS {
        return Err(SharingFailure::Failed);
    }

    let mut out = Vec::with_capacity(assets.len() + 1);
    out.push(PageFile {
        path: ARTIFACT_ENTRY.to_owned(),
        bytes: with_meta(&page_html).into_bytes(),
    });
    let mut seen_lower = HashSet::with_capacity(assets.len());
    for asset in assets {
        if !validate_viewer_asset_path(&asset.path) || asset.bytes.len() > MAX_VIEWER_FILE_BYTES {
            return Err(SharingFailure::Failed);
        }
        let key: String = asset.path.nfc().collect::<String>().to_lowercase();
        if !seen_lower.insert(key) {
            return Err(SharingFailure::Failed);
        }
        out.push(PageFile {
            path: format!("{VIEWER_PREFIX}{}", asset.path),
            bytes: asset.bytes,
        });
    }
    Ok(out)
}

/// In-memory viewer asset provider for desktop embedded (`include_bytes!`) viewer bundles or tests.
#[derive(Clone, Default)]
pub struct StaticViewerAssets {
    by_type: HashMap<ArtifactTypeName, Vec<ViewerAsset>>,
    grammars: HashMap<String, Vec<ViewerAsset>>,
}

impl StaticViewerAssets {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_type_assets(mut self, kind: ArtifactTypeName, assets: Vec<ViewerAsset>) -> Self {
        self.by_type.insert(kind, assets);
        self
    }

    pub fn with_language_grammar(
        mut self,
        lang: impl Into<String>,
        assets: Vec<ViewerAsset>,
    ) -> Self {
        self.grammars
            .insert(lang.into().to_ascii_lowercase(), assets);
        self
    }
}

impl ViewerAssetsProvider for StaticViewerAssets {
    fn viewer_files(
        &self,
        kind: ArtifactTypeName,
        languages: &[String],
    ) -> Result<Vec<ViewerAsset>, SharingFailure> {
        let Some(base) = self.by_type.get(&kind) else {
            return Err(SharingFailure::Failed);
        };
        let mut out = Vec::with_capacity(base.len());
        let mut seen = HashSet::new();
        for asset in base {
            if seen.insert(asset.path.clone()) {
                out.push(asset.clone());
            }
        }
        if kind == ArtifactTypeName::Document {
            for lang in languages {
                if let Some(files) = self.grammars.get(&lang.to_ascii_lowercase()) {
                    for asset in files {
                        if seen.insert(asset.path.clone()) {
                            out.push(asset.clone());
                        }
                    }
                }
            }
        }
        Ok(out)
    }
}

/// Reads built viewer assets from a packaged `viewers/` directory on disk, validating
/// containment, `parts.json` (when populated), and symlink/reparse/hardlink safety.
#[derive(Clone, Debug)]
pub struct DiskViewerAssets {
    root: PathBuf,
}

impl DiskViewerAssets {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
}

impl ViewerAssetsProvider for DiskViewerAssets {
    fn viewer_files(
        &self,
        kind: ArtifactTypeName,
        languages: &[String],
    ) -> Result<Vec<ViewerAsset>, SharingFailure> {
        if !self.root.is_absolute() {
            return Err(SharingFailure::Failed);
        }
        let root_meta = fs::symlink_metadata(&self.root).map_err(|_| SharingFailure::Failed)?;
        if is_symlink_or_reparse(&root_meta) || !root_meta.is_dir() {
            return Err(SharingFailure::Failed);
        }
        let entry = kind.as_str();
        let entry_js = format!("{entry}.js");
        let entry_css = format!("{entry}.css");

        let mut rel_paths: Vec<String> = Vec::new();
        let mut seen = HashSet::new();

        // Prefer explicit `parts.json` manifest when it lists the entry's assets.
        let manifest_paths = read_parts_manifest(&self.root, entry, languages)?;
        if let Some(listed) = manifest_paths {
            for rel in listed {
                push_unique_viewer_path(rel, &mut rel_paths, &mut seen);
            }
        } else {
            // Fallback for packaged `viewers/` directory layout from `copyViewerBundle`.
            push_unique_viewer_path(entry_js.clone(), &mut rel_paths, &mut seen);
            push_unique_viewer_path(entry_css.clone(), &mut rel_paths, &mut seen);
            if let Ok(rd) = fs::read_dir(&self.root) {
                let mut libs = Vec::new();
                for item in rd.flatten() {
                    let Some(name) = item.file_name().to_str().map(str::to_owned) else {
                        continue;
                    };
                    if is_lib_css(&name) {
                        libs.push(name);
                    }
                }
                libs.sort();
                for lib in libs {
                    push_unique_viewer_path(lib, &mut rel_paths, &mut seen);
                }
            }
            for sub in ["chunks", "assets"] {
                let sub_dir = self.root.join(sub);
                match fs::symlink_metadata(&sub_dir) {
                    Ok(meta) if !is_symlink_or_reparse(&meta) && meta.is_dir() => {
                        collect_safe_tree(&sub_dir, sub, &mut rel_paths, &mut seen)?;
                    }
                    Ok(_) => return Err(SharingFailure::Failed),
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) => return Err(SharingFailure::Failed),
                }
            }
        }

        if !seen.contains(&entry_js) || !seen.contains(&entry_css) {
            return Err(SharingFailure::Failed);
        }
        if rel_paths.len() > MAX_VIEWER_ASSETS {
            return Err(SharingFailure::Failed);
        }

        let mut assets = Vec::with_capacity(rel_paths.len());
        for rel in rel_paths {
            let bytes = read_checked_viewer_file(&self.root, &rel)?;
            assets.push(ViewerAsset { path: rel, bytes });
        }
        Ok(assets)
    }
}

fn push_unique_viewer_path(rel: String, rel_paths: &mut Vec<String>, seen: &mut HashSet<String>) {
    if validate_viewer_asset_path(&rel) && seen.insert(rel.clone()) {
        rel_paths.push(rel);
    }
}

fn is_lib_css(name: &str) -> bool {
    let Some(rest) = name
        .strip_prefix("lib")
        .and_then(|s| s.strip_suffix(".css"))
    else {
        return false;
    };
    rest.bytes().all(|b| b.is_ascii_digit())
}

fn read_parts_manifest(
    root: &Path,
    entry: &str,
    languages: &[String],
) -> Result<Option<Vec<String>>, SharingFailure> {
    let parts_path = root.join("parts.json");
    let meta = match fs::symlink_metadata(&parts_path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(SharingFailure::Failed),
    };
    if is_symlink_or_reparse(&meta)
        || !is_regular_single_link_file(&meta)
        || meta.len() > MAX_VIEWER_PARTS_BYTES
    {
        return Err(SharingFailure::Failed);
    }
    let mut raw = Vec::new();
    File::open(&parts_path)
        .map_err(|_| SharingFailure::Failed)?
        .take(MAX_VIEWER_PARTS_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(|_| SharingFailure::Failed)?;
    if raw.len() as u64 > MAX_VIEWER_PARTS_BYTES {
        return Err(SharingFailure::Failed);
    }
    let val: Value = serde_json::from_slice(&raw).map_err(|_| SharingFailure::Failed)?;
    let obj = val.as_object().ok_or(SharingFailure::Failed)?;
    let Some(entry_val) = obj.get(entry) else {
        return Ok(None);
    };
    let Some(arr) = entry_val.as_array() else {
        return Err(SharingFailure::Failed);
    };
    let mut paths = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item.as_str().ok_or(SharingFailure::Failed)?;
        if !validate_viewer_asset_path(s) {
            return Err(SharingFailure::Failed);
        }
        paths.push(s.to_owned());
    }
    if entry == "document" {
        let grammar_map = obj
            .get("grammars")
            .or_else(|| obj.get("languages"))
            .and_then(Value::as_object);
        if let Some(map) = grammar_map {
            for lang in languages {
                if let Some(list) = map
                    .get(&lang.to_ascii_lowercase())
                    .and_then(Value::as_array)
                {
                    for item in list {
                        let s = item.as_str().ok_or(SharingFailure::Failed)?;
                        if !validate_viewer_asset_path(s) {
                            return Err(SharingFailure::Failed);
                        }
                        paths.push(s.to_owned());
                    }
                }
            }
        }
    }
    if paths.is_empty() {
        return Ok(None);
    }
    Ok(Some(paths))
}

fn collect_safe_tree(
    dir: &Path,
    prefix: &str,
    out: &mut Vec<String>,
    seen: &mut HashSet<String>,
) -> Result<(), SharingFailure> {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map_err(|_| SharingFailure::Failed)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| SharingFailure::Failed)?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry
            .file_name()
            .to_str()
            .ok_or(SharingFailure::Failed)?
            .to_owned();
        if name.starts_with('.') {
            return Err(SharingFailure::Failed);
        }
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|_| SharingFailure::Failed)?;
        if is_symlink_or_reparse(&meta) {
            return Err(SharingFailure::Failed);
        }
        let rel = format!("{prefix}/{name}");
        if meta.is_dir() {
            collect_safe_tree(&path, &rel, out, seen)?;
        } else {
            if !is_regular_single_link_file(&meta) {
                return Err(SharingFailure::Failed);
            }
            if name.ends_with(".map") {
                continue;
            }
            if !validate_viewer_asset_path(&rel) {
                return Err(SharingFailure::Failed);
            }
            if seen.insert(rel.clone()) {
                out.push(rel);
                if out.len() > MAX_VIEWER_ASSETS {
                    return Err(SharingFailure::Failed);
                }
            }
        }
    }
    Ok(())
}

fn read_checked_viewer_file(root: &Path, rel: &str) -> Result<Vec<u8>, SharingFailure> {
    if !validate_viewer_asset_path(rel) {
        return Err(SharingFailure::Failed);
    }
    let mut cur = root.to_path_buf();
    let segments: Vec<&str> = rel.split('/').collect();
    for (idx, seg) in segments.iter().enumerate() {
        cur.push(seg);
        let meta = fs::symlink_metadata(&cur).map_err(|_| SharingFailure::Failed)?;
        if is_symlink_or_reparse(&meta) {
            return Err(SharingFailure::Failed);
        }
        if idx + 1 < segments.len() {
            if !meta.is_dir() {
                return Err(SharingFailure::Failed);
            }
        } else {
            if !is_regular_single_link_file(&meta) || meta.len() as usize > MAX_VIEWER_FILE_BYTES {
                return Err(SharingFailure::Failed);
            }
            let mut buf = Vec::with_capacity(meta.len() as usize);
            File::open(&cur)
                .map_err(|_| SharingFailure::Failed)?
                .take((MAX_VIEWER_FILE_BYTES + 1) as u64)
                .read_to_end(&mut buf)
                .map_err(|_| SharingFailure::Failed)?;
            if buf.len() > MAX_VIEWER_FILE_BYTES {
                return Err(SharingFailure::Failed);
            }
            return Ok(buf);
        }
    }
    Err(SharingFailure::Failed)
}
