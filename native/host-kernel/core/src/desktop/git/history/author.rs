//! Commit author metadata, initials, deterministic palette index, and
//! capability-keyed avatar URL mapping.
//!
//! Mirrors `resolveCommitAuthorAvatarUrl`, `extractAuthorInitials`,
//! `authorPaletteIndex`, `registerCommitAvatarUrl`, and `rememberCommitAuthor`
//! in `native/desktop/preview/live-git.ts`. Raw e-mail addresses are never
//! emitted on the wire.

use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};

use super::parse::{is_js_whitespace, trim_js};

pub(super) const MAX_COMMIT_AVATARS: usize = 500;
pub(super) const MAX_CACHED_COMMIT_AUTHORS: usize = 512;

const GITHUB_NOREPLY_DOMAIN: &str = "@users.noreply.github.com";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CachedAuthor {
    pub(super) author: String,
    pub(super) author_initials: String,
    pub(super) author_palette: usize,
    pub(super) avatar_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AuthorMeta {
    pub(super) author: String,
    pub(super) author_initials: String,
    pub(super) author_palette: usize,
    pub(super) avatar_key: Option<String>,
}

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

pub(super) fn resolve_avatar_url(email: Option<&str>) -> Option<String> {
    let normalized = trim_js(email.unwrap_or("")).to_lowercase();
    if normalized.is_empty() {
        return None;
    }
    if let Some(local) = normalized.strip_suffix(GITHUB_NOREPLY_DOMAIN) {
        if let Some((id, user)) = local.split_once('+') {
            let valid_id = !id.is_empty()
                && matches!(id.as_bytes()[0], b'1'..=b'9')
                && id.bytes().all(|b| b.is_ascii_digit());
            let valid_user =
                !user.is_empty() && !user.contains('@') && !user.chars().any(is_js_whitespace);
            if valid_id && valid_user {
                return Some(format!("https://avatars.githubusercontent.com/u/{id}?s=64"));
            }
            return None;
        }
        if is_github_noreply_username(local) {
            return Some(format!("https://github.com/{local}.png?size=64"));
        }
        return None;
    }
    if is_standard_email(&normalized) {
        let hash = sha256_hex(normalized.as_bytes());
        return Some(format!("https://www.gravatar.com/avatar/{hash}?s=64&d=404"));
    }
    None
}

fn is_github_noreply_username(local: &str) -> bool {
    let bytes = local.as_bytes();
    if bytes.is_empty() || bytes.len() > 39 {
        return false;
    }
    let is_alnum = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    if !is_alnum(bytes[0]) || !is_alnum(*bytes.last().unwrap_or(&0)) {
        return false;
    }
    bytes.iter().all(|&b| is_alnum(b) || b == b'-')
}

fn is_standard_email(value: &str) -> bool {
    if value.chars().any(is_js_whitespace) {
        return false;
    }
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.len() < 3 || domain.contains('@') {
        return false;
    }
    // Matches JS /^[^\s@]+@[^\s@]+\.[^\s@]+$/ where '.' must appear with at least one
    // character before and after it inside the domain portion.
    domain
        .char_indices()
        .any(|(idx, ch)| ch == '.' && idx > 0 && idx + 1 < domain.len())
}

fn strip_bot_suffix(value: &str) -> &str {
    const SUFFIX: &str = "[bot]";
    if value.len() >= SUFFIX.len()
        && value.is_char_boundary(value.len() - SUFFIX.len())
        && value[value.len() - SUFFIX.len()..].eq_ignore_ascii_case(SUFFIX)
    {
        &value[..value.len() - SUFFIX.len()]
    } else {
        value
    }
}

fn clean_author_seed(name: Option<&str>, email: Option<&str>) -> String {
    let trimmed_name = trim_js(strip_bot_suffix(trim_js(name.unwrap_or(""))));
    if !trimmed_name.is_empty() {
        return trimmed_name.to_owned();
    }
    let trimmed_email = trim_js(email.unwrap_or(""));
    if trimmed_email.is_empty() {
        return String::new();
    }
    let local = trimmed_email
        .split_once('@')
        .map_or(trimmed_email, |(before, _)| before);
    let without_id = match local.split_once('+') {
        Some((digits, rest))
            if !digits.is_empty()
                && digits.bytes().all(|b| b.is_ascii_digit())
                && !rest.is_empty() =>
        {
            rest
        }
        _ => local,
    };
    trim_js(strip_bot_suffix(without_id)).to_owned()
}

fn first_alnum_char(segment: &str) -> Option<char> {
    segment.chars().find(|c| c.is_alphanumeric())
}

fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        // Han (CJK Unified Ideographs, Extensions, Compatibility, Radicals)
        0x2E80..=0x2EFF
            | 0x2F00..=0x2FDF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2FA1F
            | 0x30000..=0x323AF
            // Hiragana
            | 0x3040..=0x309F
            | 0x1B001..=0x1B11F
            | 0x1B132..=0x1B155
            // Katakana
            | 0x30A0..=0x30FF
            | 0x31F0..=0x31FF
            | 0xFF65..=0xFF9F
            // Hangul
            | 0x1100..=0x11FF
            | 0x3130..=0x318F
            | 0xA960..=0xA97F
            | 0xAC00..=0xD7AF
            | 0xD7B0..=0xD7FF
    )
}

pub(super) fn extract_initials(name: Option<&str>, email: Option<&str>) -> String {
    let seed = clean_author_seed(name, email);
    if seed.is_empty() {
        return "?".to_owned();
    }
    let space_parts: Vec<char> = seed
        .split(is_js_whitespace)
        .filter(|part| !part.is_empty())
        .filter_map(first_alnum_char)
        .collect();
    let Some(leading) = space_parts.first().copied().or_else(|| seed.chars().next()) else {
        return "?".to_owned();
    };
    if is_cjk_char(leading) {
        return leading.to_string();
    }
    if space_parts.len() >= 2 {
        let mut combined = String::with_capacity(8);
        combined.push(leading);
        combined.push(*space_parts.last().unwrap_or(&leading));
        return combined.to_uppercase();
    }
    let delimited_parts: Vec<char> = seed
        .split(['.', '_', '-'])
        .filter(|part| !part.is_empty())
        .filter_map(first_alnum_char)
        .collect();
    if delimited_parts.len() >= 2 && !is_cjk_char(delimited_parts[0]) {
        let mut combined = String::with_capacity(8);
        combined.push(delimited_parts[0]);
        combined.push(*delimited_parts.last().unwrap_or(&delimited_parts[0]));
        return combined.to_uppercase();
    }
    leading.to_uppercase().to_string()
}

fn fnv1a32_utf16(input: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for unit in input.encode_utf16() {
        hash ^= u32::from(unit);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

pub(super) fn palette_index(name: Option<&str>, email: Option<&str>) -> usize {
    let email_key = trim_js(email.unwrap_or("")).to_lowercase();
    let key = if !email_key.is_empty() {
        email_key
    } else {
        trim_js(name.unwrap_or("")).to_lowercase()
    };
    if key.is_empty() {
        return 1; // slate
    }
    (fnv1a32_utf16(&key) % 8) as usize
}

pub(super) fn register_avatar_url(
    avatars: &mut HashMap<String, String>,
    order: &mut VecDeque<String>,
    url: Option<&str>,
) -> Option<String> {
    let url = url?;
    let key = sha256_hex(url.as_bytes())[..16].to_owned();
    if !avatars.contains_key(&key) {
        avatars.insert(key.clone(), url.to_owned());
        order.push_back(key.clone());
        while avatars.len() > MAX_COMMIT_AVATARS {
            if let Some(oldest) = order.pop_front() {
                if oldest != key {
                    avatars.remove(&oldest);
                }
            } else if let Some(any_key) = avatars.keys().find(|k| *k != &key).cloned() {
                avatars.remove(&any_key);
            } else {
                break;
            }
        }
    }
    Some(key)
}

pub(super) fn remember_author<O>(
    oid: &str,
    raw_author: Option<&str>,
    raw_email: Option<&str>,
    history: &mut super::History,
    is_oid: O,
) -> AuthorMeta
where
    O: Fn(&str) -> bool,
{
    let super::History {
        avatars,
        avatar_order,
        authors,
        author_order,
        ..
    } = history;
    let author = raw_author.unwrap_or("").to_owned();
    let author_initials = extract_initials(Some(&author), raw_email);
    let author_palette = palette_index(Some(&author), raw_email);
    let avatar_url = resolve_avatar_url(raw_email);
    let avatar_key = register_avatar_url(avatars, avatar_order, avatar_url.as_deref());

    if is_oid(oid) && (!author.is_empty() || avatar_key.is_some()) {
        if authors.remove(oid).is_some()
            && let Some(pos) = author_order.iter().position(|k| k == oid)
        {
            author_order.remove(pos);
        }
        authors.insert(
            oid.to_owned(),
            CachedAuthor {
                author: author.clone(),
                author_initials: author_initials.clone(),
                author_palette,
                avatar_url,
            },
        );
        author_order.push_back(oid.to_owned());
        while authors.len() > MAX_CACHED_COMMIT_AUTHORS {
            if let Some(oldest) = author_order.pop_front() {
                if oldest != oid {
                    authors.remove(&oldest);
                }
            } else {
                break;
            }
        }
    }

    AuthorMeta {
        author,
        author_initials,
        author_palette,
        avatar_key,
    }
}
