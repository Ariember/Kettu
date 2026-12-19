//! Fonts from a local theme live as long as the platform text system. Decode
//! on the worker, and register only unique faces when the transaction commits.
use super::*;
use std::{
    borrow::Cow,
    cell::RefCell,
    collections::HashMap,
    hash::{Hash, Hasher},
    io::Read,
    sync::OnceLock,
};
use ttf_parser::{Face, name_id};

// WOFF2 headers and individual table lengths are caller controlled. Compare
// both and the actual Brotli output before entering the SFNT reconstruction
// routine (which otherwise reserves space directly from the file).
const MAX_FONT_BYTES: usize = 4 * 1024 * 1024;
const MAX_EXPANDED: usize = 32 * 1024 * 1024;
const MAX_LIVE_BYTES: usize = 128 * 1024 * 1024;
const MAX_FACES: usize = 128;

fn base128(cursor: &mut &[u8]) -> Option<usize> {
    let mut n = 0usize;
    for _ in 0..5 {
        let (&b, rest) = cursor.split_first()?;
        *cursor = rest;
        n = n.checked_mul(128)?.checked_add(usize::from(b & 127))?;
        if n > MAX_EXPANDED {
            return None;
        }
        if b & 128 == 0 {
            return Some(n);
        }
    }
    None
}

fn woff2(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut cursor = bytes.get(48..)?;
    let field =
        |offset| Some(u32::from_be_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?) as usize);
    let tables = u16::from_be_bytes(bytes[12..14].try_into().ok()?) as usize;
    let sfnt = field(16)?;
    if !bytes.starts_with(b"wOF2")
        || &bytes[4..8] == b"ttcf"
        || field(8)? != bytes.len()
        || !(1..=256).contains(&tables)
        || sfnt > MAX_EXPANDED
    {
        return None;
    }
    let mut expanded = 12 + tables * 16;
    let mut decoded = 0usize;
    for _ in 0..tables {
        let (&flags, tail) = cursor.split_first()?;
        cursor = tail;
        let glyph_table = match flags & 63 {
            10 | 11 => true,
            63 => {
                let (tag, tail) = cursor.split_at_checked(4)?;
                cursor = tail;
                tag == b"glyf" || tag == b"loca"
            }
            _ => false,
        };
        let len = base128(&mut cursor)?;
        expanded = expanded.checked_add(len.next_multiple_of(4))?;
        let uncompressed = match (glyph_table, flags >> 6) {
            (true, 0) => base128(&mut cursor)?,
            (true, 3) | (false, 0) => len,
            _ => return None,
        };
        decoded = decoded.checked_add(uncompressed)?;
        if expanded > MAX_EXPANDED || decoded > MAX_EXPANDED {
            return None;
        }
    }
    if expanded != sfnt || decoded == 0 {
        return None;
    }
    let stream = cursor.get(..field(20)?)?;
    let mut bounded = brotli::Decompressor::new(stream, 4096).take(decoded as u64 + 1);
    if std::io::copy(&mut bounded, &mut std::io::sink()).ok()? != decoded as u64 {
        return None;
    }
    // The decoder assumes internally consistent transformed glyph records.
    let font = std::panic::catch_unwind(|| woff2_patched::convert_woff2_to_ttf(&mut &bytes[..]))
        .ok()?
        .ok()?;
    (font.len() <= MAX_EXPANDED).then_some(font)
}

struct Decoded {
    family: String,
    data: Vec<u8>,
    fingerprint: u64,
}

fn decode(mime: &str, bytes: &[u8]) -> Option<Decoded> {
    if bytes.len() > MAX_FONT_BYTES {
        return None;
    }
    let data = match mime {
        "font/ttf" | "font/otf" => bytes.to_vec(),
        "font/woff2" => woff2(bytes)?,
        _ => return None,
    };
    let face = Face::parse(&data, 0).ok()?;
    let family = [name_id::TYPOGRAPHIC_FAMILY, name_id::FAMILY]
        .into_iter()
        .find_map(|id| {
            face.names()
                .into_iter()
                .filter(|name| name.name_id == id)
                .filter_map(|name| name.to_string())
                .find(|name| {
                    !name.is_empty() && name.len() <= 256 && !name.chars().any(char::is_control)
                })
        })?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    data.hash(&mut hasher);
    Some(Decoded {
        family,
        data,
        fingerprint: hasher.finish(),
    })
}

// GPUI does not unload fonts. Bound both permanent name slots and the bytes
// handed to the system so selecting or updating packages cannot grow them
// indefinitely. Never intern a name typed in the picker or from the wire.
static NAMES: [OnceLock<String>; MAX_FACES] = [const { OnceLock::new() }; MAX_FACES];
#[derive(Default)]
struct Registered {
    names: HashMap<(u64, usize), &'static str>,
    bytes: usize,
}
thread_local! {
    static REGISTERED:RefCell<Registered>=RefCell::new(Registered::default());
}

fn register(font: Decoded, cx: &gpui::App) -> Option<&'static str> {
    REGISTERED.with_borrow_mut(|registry| {
        let key = (font.fingerprint, font.data.len());
        if let Some(name) = registry.names.get(&key) {
            return Some(*name);
        }
        let size = registry.bytes.checked_add(font.data.len())?;
        if size > MAX_LIVE_BYTES {
            return None;
        }
        let slot = NAMES
            .iter()
            .find(|s| s.get().is_none_or(|name| name == &font.family))?;
        cx.text_system()
            .add_fonts(vec![Cow::Owned(font.data)])
            .ok()?;
        let family = slot.get_or_init(|| font.family).as_str();
        registry.names.insert(key, family);
        registry.bytes = size;
        Some(family)
    })
}

#[derive(Default)]
pub(super) struct Typefaces {
    ready: Vec<(String, Decoded)>,
    loaded: HashMap<String, &'static str>,
}

impl Package {
    pub(super) fn decode_fonts(&mut self) {
        let mut total = 0usize;
        for face in &self.manifest.fonts.faces {
            let font = face
                .id
                .and_then(|id| decode(self.mime.get(&id)?, self.bytes.get(&id)?));
            if let Some(decoded) = font
                && total + decoded.data.len() <= MAX_LIVE_BYTES
            {
                total += decoded.data.len();
                self.typefaces.ready.push((face.family.clone(), decoded));
            } else if !self.manifest.unsupported.iter().any(|k| k == "font") {
                self.manifest.unsupported.push("font".into());
            }
        }
    }

    pub(super) fn register_fonts(&mut self, cx: &gpui::App) {
        for (alias, font) in std::mem::take(&mut self.typefaces.ready) {
            if let Some(name) = register(font, cx) {
                self.typefaces.loaded.insert(alias, name);
            } else if !self.manifest.unsupported.iter().any(|k| k == "font") {
                self.manifest.unsupported.push("font".into());
            }
        }
    }

    pub(super) fn face(&self, key: &str) -> Option<&'static str> {
        let fonts = &self.manifest.fonts;
        let value = match key {
            "ui" => &fonts.ui,
            "code" => &fonts.code,
            "prose" => &fonts.prose,
            "heading" => &fonts.heading,
            _ => return None,
        }
        .as_deref()?;
        match value {
            "system" if key == "code" => Some(if cfg!(windows) {
                "Consolas"
            } else if cfg!(target_os = "macos") {
                "Menlo"
            } else {
                "monospace"
            }),
            "system" => Some(".SystemUIFont"),
            "inter" => Some("Inter"),
            "source-serif-4" => Some("Source Serif 4"),
            "jetbrains-mono" => Some("JetBrains Mono"),
            _ => self.typefaces.loaded.get(value).copied(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn theme_faces_follow_roles_and_never_use_unregistered_aliases() {
        let mut package = Package::default();
        package.manifest.fonts.ui = Some("system".into());
        package.manifest.fonts.code = Some("jetbrains-mono".into());
        package.manifest.fonts.heading = Some("source-serif-4".into());
        package.manifest.fonts.prose = Some("Custom".into());
        assert_eq!(package.face("ui"), Some(".SystemUIFont"));
        assert_eq!(package.face("heading"), Some("Source Serif 4"));
        assert_eq!(package.face("code"), Some("JetBrains Mono"));
        assert_eq!(package.face("prose"), None);
        package
            .typefaces
            .loaded
            .insert("Custom".into(), "Test Family");
        assert_eq!(package.face("prose"), Some("Test Family"));
    }
    #[test]
    fn validates_font_frames_before_registering_them() {
        let bytes = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../node_modules/@fontsource-variable/inter/files/inter-latin-wght-normal.woff2"
        ));
        let font = decode("font/woff2", bytes).unwrap();
        assert!(font.family.starts_with("Inter"));
        assert!(decode("font/ttf", &font.data).is_some());
        assert!(decode("font/otf", bytes).is_none());
        for offset in [8, 16, 20, 49] {
            let mut invalid = bytes.to_vec();
            invalid[offset..offset + 4].fill(0xff);
            assert!(decode("font/woff2", &invalid).is_none());
        }
        assert!(decode("font/woff2", &bytes[..32]).is_none());
        assert!(decode("font/ttf", &[0; 12]).is_none());
    }
}
