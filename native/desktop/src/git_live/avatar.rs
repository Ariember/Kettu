//! Bounded, off-thread GitHub author avatar cache for live Git PR and reference views.
//! Only host-fetched `data:image/{png,jpeg,gif,webp};base64,...` payloads are decoded.
use crate::base64::decode_base64;
use gpui::{Image, ImageFormat};
use std::{
    collections::HashMap,
    io::Cursor,
    sync::Arc,
    time::{Duration, Instant},
};

const MAX_AVATAR_BYTES: usize = 512 * 1024;
const MAX_CACHED_AVATARS: usize = 128;
const FAILURE_RETRY: Duration = Duration::from_secs(60);
const EDGE: u32 = 64;

pub(crate) const AUTHOR_PALETTES: [(&str, &str); 8] = [
    ("bot-avatar-fox-bg", "bot-avatar-fox-fg"),
    ("bot-avatar-slate-bg", "bot-avatar-slate-fg"),
    ("bot-avatar-sage-bg", "bot-avatar-sage-fg"),
    ("bot-avatar-indigo-bg", "bot-avatar-indigo-fg"),
    ("bot-avatar-amber-bg", "bot-avatar-amber-fg"),
    ("bot-avatar-rose-bg", "bot-avatar-rose-fg"),
    ("bot-avatar-cyan-bg", "bot-avatar-cyan-fg"),
    ("bot-avatar-plum-bg", "bot-avatar-plum-fg"),
];

pub(crate) fn author_palette_tokens(index: usize) -> (&'static str, &'static str) {
    AUTHOR_PALETTES[index % AUTHOR_PALETTES.len()]
}

/// Matches `live-git.ts` `COMMIT_AVATAR_KEY_RE = /^[0-9a-f]{16}$/`.
pub(crate) fn is_valid_commit_avatar_key(key: &str) -> bool {
    key.len() == 16 && key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(crate) fn commit_avatar_cache_key(key: &str) -> String {
    format!("commit:{key}")
}

fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3040..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2A6DF
    )
}

fn first_alnum(segment: &str) -> Option<char> {
    segment.chars().find(|ch| ch.is_alphanumeric())
}

pub(crate) fn fallback_author_initials(name: &str) -> String {
    let trimmed = name.trim();
    let seed = trimmed
        .strip_suffix("[bot]")
        .or_else(|| trimmed.strip_suffix("[BOT]"))
        .unwrap_or(trimmed)
        .trim();
    if seed.is_empty() {
        return "?".to_owned();
    }
    let space_parts: Vec<char> = seed.split_whitespace().filter_map(first_alnum).collect();
    let Some(leading) = space_parts.first().copied().or_else(|| seed.chars().next()) else {
        return "?".to_owned();
    };
    if is_cjk_char(leading) {
        return leading.to_string();
    }
    if space_parts.len() >= 2
        && let Some(&last) = space_parts.last()
    {
        return format!("{leading}{last}").to_uppercase();
    }
    let delimited: Vec<char> = seed
        .split(['.', '_', '-'])
        .filter_map(first_alnum)
        .collect();
    if delimited.len() >= 2
        && !is_cjk_char(delimited[0])
        && let Some(&last) = delimited.last()
    {
        return format!("{}{last}", delimited[0]).to_uppercase();
    }
    leading.to_string().to_uppercase()
}

pub(crate) fn fallback_palette_index(name: &str) -> usize {
    let key = name.trim().to_lowercase();
    if key.is_empty() {
        return 1; // slate
    }
    let mut hash: u32 = 0x811c_9dc5;
    for unit in key.encode_utf16() {
        hash ^= u32::from(unit);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    (hash as usize) % AUTHOR_PALETTES.len()
}

/// Matches `@shared/git` `GITHUB_LOGIN = /^[A-Za-z0-9][\w-]{0,99}(?:\[bot\])?$/`.
pub(crate) fn is_valid_github_login(login: &str) -> bool {
    let base = login.strip_suffix("[bot]").unwrap_or(login);
    let bytes = base.as_bytes();
    if bytes.is_empty() || bytes.len() > 100 {
        return false;
    }
    bytes[0].is_ascii_alphanumeric()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
}

enum AvatarEntry {
    Loading,
    Ready(Arc<Image>),
    Missing,
    Failed(Instant),
}

#[derive(Default)]
pub(crate) struct AvatarCache {
    entries: HashMap<String, AvatarEntry>,
    order: Vec<String>,
}

impl AvatarCache {
    pub(crate) fn image(&self, login: &str) -> Option<&Arc<Image>> {
        match self.entries.get(login) {
            Some(AvatarEntry::Ready(img)) => Some(img),
            _ => None,
        }
    }

    pub(crate) fn needs_fetch(&self, login: &str) -> bool {
        if !is_valid_github_login(login) {
            return false;
        }
        self.needs_fetch_raw(login)
    }

    pub(crate) fn needs_fetch_commit_key(&self, key: &str) -> bool {
        if !is_valid_commit_avatar_key(key) {
            return false;
        }
        let cache_key = commit_avatar_cache_key(key);
        self.needs_fetch_raw(&cache_key)
    }

    pub(crate) fn commit_image(&self, key: &str) -> Option<&Arc<Image>> {
        if !is_valid_commit_avatar_key(key) {
            return None;
        }
        let cache_key = commit_avatar_cache_key(key);
        self.image(&cache_key)
    }

    fn needs_fetch_raw(&self, key: &str) -> bool {
        match self.entries.get(key) {
            None => true,
            Some(AvatarEntry::Failed(at)) => at.elapsed() >= FAILURE_RETRY,
            Some(AvatarEntry::Loading | AvatarEntry::Ready(_) | AvatarEntry::Missing) => false,
        }
    }

    pub(crate) fn mark_loading(&mut self, login: &str) {
        self.insert(login.to_owned(), AvatarEntry::Loading);
    }

    pub(crate) fn finish_decoded(
        &mut self,
        login: &str,
        had_data: bool,
        image: Option<Arc<Image>>,
    ) {
        let entry = if !had_data {
            AvatarEntry::Missing
        } else if let Some(img) = image {
            AvatarEntry::Ready(img)
        } else {
            AvatarEntry::Failed(Instant::now())
        };
        self.insert(login.to_owned(), entry);
    }

    pub(crate) fn mark_failed(&mut self, login: &str) {
        self.insert(login.to_owned(), AvatarEntry::Failed(Instant::now()));
    }

    pub(crate) fn clear_loading(&mut self, login: &str) {
        if matches!(self.entries.get(login), Some(AvatarEntry::Loading)) {
            self.entries.remove(login);
            self.order.retain(|item| item != login);
        }
    }

    fn insert(&mut self, login: String, entry: AvatarEntry) {
        self.order.retain(|item| item != &login);
        self.order.push(login.clone());
        self.entries.insert(login, entry);
        while self.entries.len() > MAX_CACHED_AVATARS {
            let oldest = self.order.remove(0);
            self.entries.remove(&oldest);
        }
    }
}

pub(crate) fn decode_avatar(data: &str) -> Option<Arc<Image>> {
    let (header, encoded) = data.split_once(',')?;
    let format = match header {
        "data:image/png;base64" => image::ImageFormat::Png,
        "data:image/jpeg;base64" => image::ImageFormat::Jpeg,
        "data:image/gif;base64" => image::ImageFormat::Gif,
        "data:image/webp;base64" => image::ImageFormat::WebP,
        _ => return None,
    };
    let bytes = decode_base64(encoded, MAX_AVATAR_BYTES)?;
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    let source = reader.decode().ok()?;
    let side = source.width().min(source.height());
    if side == 0 {
        return None;
    }
    let square = source.crop_imm(
        (source.width() - side) / 2,
        (source.height() - side) / 2,
        side,
        side,
    );
    let thumbnail = square.thumbnail(EDGE, EDGE);
    let mut png = Cursor::new(Vec::new());
    thumbnail.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(Arc::new(Image::from_bytes(
        ImageFormat::Png,
        png.into_inner(),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PICTURE: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

    #[test]
    fn validates_github_logins_matching_shared_contract() {
        assert!(is_valid_github_login("octocat"));
        assert!(is_valid_github_login("dependabot[bot]"));
        assert!(is_valid_github_login("user_emu-1"));
        assert!(!is_valid_github_login(""));
        assert!(!is_valid_github_login("-bad"));
        assert!(!is_valid_github_login("a/b"));
        assert!(!is_valid_github_login("bad login"));
    }

    #[test]
    fn decodes_only_bounded_static_data_url_rasters() {
        assert!(decode_avatar(PICTURE).is_some());
        assert!(decode_avatar("https://avatars.githubusercontent.com/u/1").is_none());
        assert!(decode_avatar(&PICTURE.replace("image/png", "image/svg+xml")).is_none());
    }

    #[test]
    fn caches_decoded_avatars_and_missing_results() {
        let mut cache = AvatarCache::default();
        assert!(cache.needs_fetch("octocat"));
        cache.mark_loading("octocat");
        assert!(!cache.needs_fetch("octocat"));
        cache.finish_decoded("octocat", true, decode_avatar(PICTURE));
        assert!(cache.image("octocat").is_some());
        assert!(!cache.needs_fetch("octocat"));

        cache.mark_loading("ghost");
        cache.finish_decoded("ghost", false, None);
        assert!(cache.image("ghost").is_none());
        assert!(!cache.needs_fetch("ghost"));

        cache.mark_loading("cancelled");
        assert!(!cache.needs_fetch("cancelled"));
        cache.clear_loading("cancelled");
        assert!(cache.needs_fetch("cancelled"));

        assert!(is_valid_commit_avatar_key("0123456789abcdef"));
        assert!(!is_valid_commit_avatar_key("0123456789abcde"));
        assert!(!is_valid_commit_avatar_key("0123456789ABCDEF"));
        assert_eq!(fallback_author_initials("Ada Lovelace"), "AL");
        assert_eq!(fallback_author_initials("john.doe"), "JD");
        assert_eq!(fallback_author_initials("dependabot[bot]"), "D");
        assert_eq!(fallback_author_initials("张三"), "张");
        assert_eq!(fallback_author_initials(""), "?");
        assert_eq!(fallback_palette_index(""), 1);
        assert!(cache.needs_fetch_commit_key("0123456789abcdef"));
        let ck = commit_avatar_cache_key("0123456789abcdef");
        cache.mark_loading(&ck);
        assert!(!cache.needs_fetch_commit_key("0123456789abcdef"));
        cache.finish_decoded(&ck, true, decode_avatar(PICTURE));
        assert!(cache.commit_image("0123456789abcdef").is_some());
    }
}
