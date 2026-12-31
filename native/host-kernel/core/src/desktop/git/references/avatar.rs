//! Trusted avatar URL validation, image sniffing, base64 data-URL encoding, and bounded caches.
//!
//! Mirrors `src/host-services/avatars.ts`, `src/agent-host/git/gh.ts` (`viewAvatarUrl`),
//! `src/agent-host/git/github.ts` (`userArgs`, `mapAvatarUrl`), and `native/desktop/preview/live-git.ts`
//! (`avatarUrl` and `commitAvatar`).

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;

use super::{LruCache, is_github_login};

const GITHUB_AVATAR_HOST: &str = "avatars.githubusercontent.com";
const GITHUB_WEB_HOST: &str = "github.com";
const GRAVATAR_HOSTS: [&str; 3] = ["www.gravatar.com", "gravatar.com", "secure.gravatar.com"];
const AVATAR_SIZE: &str = "64";
const MAX_AVATAR_URL_BYTES: usize = 1_024;

pub(super) const MAX_AVATAR_BYTES: usize = 512 * 1024;
pub(super) const AVATAR_FAILURE_TTL_MS: u64 = 30_000;
pub(super) const AVATAR_MISS_TTL_MS: u64 = 10 * 60_000;
const AVATAR_URL_CACHE_SIZE: usize = 200;
const AVATAR_PICTURE_CACHE_SIZE: usize = 300;
const AVATAR_FAILURE_CACHE_SIZE: usize = 500;

/// Bounded cache for GitHub user avatar URLs, encoded data URLs, and failure/miss backoffs.
#[derive(Default)]
pub(super) struct AvatarStore {
    /// Login (lowercased) -> validated `avatars.githubusercontent.com` URL (or `None` when absent/rejected).
    user_urls: LruCache<String, Option<String>>,
    /// Normalized avatar URL -> `data:image/{png,jpeg,gif,webp};base64,...`.
    pictures: LruCache<String, String>,
    /// Normalized avatar URL -> monotonic expiration timestamp (ms).
    failures: LruCache<String, u64>,
}

impl AvatarStore {
    pub(super) fn handle_avatar_url<F, A>(
        &mut self,
        root: &Path,
        data: &Value,
        now_ms: u64,
        host_code: &'static str,
        forge: &mut F,
        fetch_avatar: &mut A,
    ) -> Result<Value, &'static str>
    where
        F: FnMut(&Path, &str, &[&str], Option<&[u8]>) -> Result<String, &'static str>,
        A: FnMut(&Path, &str) -> Result<Vec<u8>, &'static str>,
    {
        validate_avatar_url_fields(data)?;
        let login = data["login"].as_str().ok_or("invalid_request")?;
        if !is_github_login(login) {
            return Err("invalid_request");
        }

        let cache_key = login.to_ascii_lowercase();
        let resolved_url = if let Some(cached) = self.user_urls.get(&cache_key) {
            cached.clone()
        } else {
            let endpoint = format!("users/{login}");
            let args = ["api", "--hostname", "github.com", endpoint.as_str()];
            let stdout = match forge(root, "gh", &args, None) {
                Ok(out) => out,
                Err(err) if err == host_code => return Err(host_code),
                Err("auth_required") => return Err("auth_required"),
                Err(_) => return Err("request_failed"),
            };
            let parsed: Value = serde_json::from_str(&stdout).map_err(|_| "request_failed")?;
            let normalized = map_github_user_avatar_url(&parsed);
            self.user_urls
                .insert(cache_key, normalized.clone(), AVATAR_URL_CACHE_SIZE);
            normalized
        };

        let Some(url) = resolved_url else {
            return Ok(json!({ "login": login, "avatar": Value::Null }));
        };
        let avatar = self.load_normalized(root, &url, now_ms, host_code, fetch_avatar)?;
        Ok(json!({ "login": login, "avatar": avatar }))
    }

    pub(super) fn handle_commit_avatar<A>(
        &mut self,
        root: &Path,
        data: &Value,
        avatars: Option<&HashMap<String, String>>,
        now_ms: u64,
        host_code: &'static str,
        fetch_avatar: &mut A,
    ) -> Result<Value, &'static str>
    where
        A: FnMut(&Path, &str) -> Result<Vec<u8>, &'static str>,
    {
        super::super::fields(data, &["key"], &[])?;
        let key = data["key"].as_str().ok_or("invalid_request")?;
        if !is_commit_avatar_key(key) {
            return Err("invalid_request");
        }
        let Some(raw_url) = avatars.and_then(|map| map.get(key)) else {
            return Ok(json!({ "key": key, "avatar": Value::Null }));
        };
        let Some(url) = avatar_request_url(raw_url) else {
            return Ok(json!({ "key": key, "avatar": Value::Null }));
        };
        let avatar = self.load_normalized(root, &url, now_ms, host_code, fetch_avatar)?;
        Ok(json!({ "key": key, "avatar": avatar }))
    }

    fn load_normalized<A>(
        &mut self,
        root: &Path,
        normalized_url: &str,
        now_ms: u64,
        host_code: &'static str,
        fetch_avatar: &mut A,
    ) -> Result<Option<String>, &'static str>
    where
        A: FnMut(&Path, &str) -> Result<Vec<u8>, &'static str>,
    {
        let key = normalized_url.to_owned();
        if let Some(picture) = self.pictures.get(&key) {
            return Ok(Some(picture.clone()));
        }
        if let Some(&expires_at) = self.failures.peek(&key) {
            if now_ms < expires_at {
                return Ok(None);
            }
            self.failures.remove(&key);
        }

        let bytes = match fetch_avatar(root, normalized_url) {
            Ok(bytes) => bytes,
            Err(err) if err == host_code => return Err(host_code),
            Err("not_found") => {
                self.remember_failure(key, now_ms.saturating_add(AVATAR_MISS_TTL_MS));
                return Ok(None);
            }
            Err(_) => {
                self.remember_failure(key, now_ms.saturating_add(AVATAR_FAILURE_TTL_MS));
                return Ok(None);
            }
        };

        if bytes.is_empty() || bytes.len() > MAX_AVATAR_BYTES {
            self.remember_failure(key, now_ms.saturating_add(AVATAR_FAILURE_TTL_MS));
            return Ok(None);
        }
        let Some(mime) = sniff_avatar_mime(&bytes) else {
            self.remember_failure(key, now_ms.saturating_add(AVATAR_FAILURE_TTL_MS));
            return Ok(None);
        };

        let picture = format!("data:{mime};base64,{}", BASE64_STANDARD.encode(&bytes));
        self.failures.remove(&key);
        self.pictures
            .insert(key, picture.clone(), AVATAR_PICTURE_CACHE_SIZE);
        Ok(Some(picture))
    }

    fn remember_failure(&mut self, key: String, expires_at: u64) {
        self.failures
            .insert(key, expires_at, AVATAR_FAILURE_CACHE_SIZE);
    }
}

fn validate_avatar_url_fields(data: &Value) -> Result<(), &'static str> {
    let obj = data.as_object().ok_or("invalid_request")?;
    if obj.len() != 3
        || obj.get("action").and_then(Value::as_str) != Some("avatarUrl")
        || obj.get("project").and_then(Value::as_str).is_none()
        || !obj.contains_key("login")
    {
        return Err("invalid_request");
    }
    Ok(())
}

/// Matches `COMMIT_AVATAR_KEY_RE = /^[0-9a-f]{16}$/`.
pub(super) fn is_commit_avatar_key(key: &str) -> bool {
    key.len() == 16 && key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Extracts and normalizes `avatar_url` from `gh api users/<login>`, allowing only
/// `https://avatars.githubusercontent.com/...`.
pub(super) fn map_github_user_avatar_url(raw: &Value) -> Option<String> {
    let url = raw.as_object()?.get("avatar_url")?.as_str()?;
    github_avatar_cdn_url(url)
}

/// Validates and normalizes a trusted Git/GitHub/Gravatar avatar URL (64 px).
pub(super) fn avatar_request_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    github_avatar_cdn_url(trimmed)
        .or_else(|| github_legacy_avatar_url(trimmed))
        .or_else(|| gravatar_avatar_url(trimmed))
}

struct ParsedHttpsUrl<'a> {
    host: String,
    path: &'a str,
    query: Option<&'a str>,
}

fn parse_strict_https_url(raw: &str) -> Option<ParsedHttpsUrl<'_>> {
    let trimmed = raw.trim();
    if trimmed.len() <= 8
        || trimmed.len() > MAX_AVATAR_URL_BYTES
        || !trimmed.is_ascii()
        || !trimmed[..8].eq_ignore_ascii_case("https://")
        || trimmed
            .bytes()
            .any(|b| b <= 0x20 || b == 0x7f || matches!(b, b'\\' | b'@'))
    {
        return None;
    }
    let after_scheme = &trimmed[8..];
    // Strip any fragment component so only network-relevant parts are parsed.
    let without_frag = after_scheme
        .split_once('#')
        .map_or(after_scheme, |(head, _)| head);
    let authority_end = without_frag.find(['/', '?']).unwrap_or(without_frag.len());
    let authority = &without_frag[..authority_end];
    if authority.is_empty() || authority.contains('@') || authority.contains(':') {
        return None;
    }
    let host = authority.to_ascii_lowercase();
    let rest = &without_frag[authority_end..];
    let (raw_path, query) = match rest.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (rest, None),
    };
    let path = if raw_path.is_empty() { "/" } else { raw_path };
    if !path.starts_with('/') || has_unsafe_path_segments(path) {
        return None;
    }
    Some(ParsedHttpsUrl { host, path, query })
}

fn has_unsafe_path_segments(path: &str) -> bool {
    if path.split('/').any(|seg| seg == "." || seg == "..") {
        return true;
    }
    // Reject percent-encoded path separators or dot-segments (%2f, %5c, %2e).
    let bytes = path.as_bytes();
    let mut i = 0;
    while i + 2 < bytes.len() {
        if bytes[i] == b'%' {
            let h1 = bytes[i + 1].to_ascii_lowercase();
            let h2 = bytes[i + 2].to_ascii_lowercase();
            if matches!((h1, h2), (b'2', b'f') | (b'5', b'c') | (b'2', b'e')) {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn github_avatar_cdn_url(raw: &str) -> Option<String> {
    let parsed = parse_strict_https_url(raw)?;
    if parsed.host != GITHUB_AVATAR_HOST || parsed.path.len() <= 1 {
        return None;
    }
    let mut params: Vec<String> = Vec::new();
    let mut set_size = false;
    if let Some(query) = parsed.query {
        for part in query.split('&') {
            if part.is_empty() {
                continue;
            }
            let key = part.split_once('=').map_or(part, |(k, _)| k);
            if key == "s" {
                if !set_size {
                    params.push(format!("s={AVATAR_SIZE}"));
                    set_size = true;
                }
            } else {
                params.push(part.to_owned());
            }
        }
    }
    if !set_size {
        params.push(format!("s={AVATAR_SIZE}"));
    }
    let normalized = format!(
        "https://{GITHUB_AVATAR_HOST}{}?{}",
        parsed.path,
        params.join("&")
    );
    (normalized.len() <= MAX_AVATAR_URL_BYTES).then_some(normalized)
}

fn github_legacy_avatar_url(raw: &str) -> Option<String> {
    let parsed = parse_strict_https_url(raw)?;
    if parsed.host != GITHUB_WEB_HOST {
        return None;
    }
    let user = parsed.path.strip_prefix('/')?.strip_suffix(".png")?;
    if !is_github_legacy_username(user) {
        return None;
    }
    Some(format!(
        "https://{GITHUB_WEB_HOST}/{user}.png?size={AVATAR_SIZE}"
    ))
}

fn is_github_legacy_username(user: &str) -> bool {
    let bytes = user.as_bytes();
    if bytes.is_empty() || bytes.len() > 39 {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() || !bytes[bytes.len() - 1].is_ascii_alphanumeric() {
        return false;
    }
    bytes
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || b == b'-')
}

fn gravatar_avatar_url(raw: &str) -> Option<String> {
    let parsed = parse_strict_https_url(raw)?;
    if !GRAVATAR_HOSTS.contains(&parsed.host.as_str()) {
        return None;
    }
    let hash = parsed.path.strip_prefix("/avatar/")?;
    if (hash.len() != 32 && hash.len() != 64) || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!(
        "https://{}/avatar/{}?s={AVATAR_SIZE}&d=404",
        parsed.host,
        hash.to_ascii_lowercase()
    ))
}

/// Validates image bytes by magic header and returns the static raster MIME type.
///
/// Rejects SVG, HTML, XML, text, and unknown binary formats.
pub(super) fn sniff_avatar_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 8 && bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        return Some("image/png");
    }
    if bytes.len() >= 3 && bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        return Some("image/jpeg");
    }
    if bytes.len() >= 6 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const PNG_BYTES: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x01];
    const JPEG_BYTES: &[u8] = &[0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10];
    const GIF_BYTES: &[u8] = b"GIF89a\x01\x00\x01\x00";
    const WEBP_BYTES: &[u8] = b"RIFF\x10\x00\x00\x00WEBPVP8 ";

    #[test]
    fn normalizes_and_validates_trusted_avatar_urls() {
        assert_eq!(
            avatar_request_url("https://avatars.githubusercontent.com/u/1?v=4").as_deref(),
            Some("https://avatars.githubusercontent.com/u/1?v=4&s=64")
        );
        assert_eq!(
            avatar_request_url("https://avatars.githubusercontent.com/u/12345?s=128&v=4")
                .as_deref(),
            Some("https://avatars.githubusercontent.com/u/12345?s=64&v=4")
        );
        assert_eq!(
            avatar_request_url("https://github.com/octocat.png?size=256").as_deref(),
            Some("https://github.com/octocat.png?size=64")
        );
        assert_eq!(
            avatar_request_url("https://github.com/a.png").as_deref(),
            Some("https://github.com/a.png?size=64")
        );
        let hex32 = "0123456789ABCDEF0123456789abcdef";
        assert_eq!(
            avatar_request_url(&format!(
                "https://www.gravatar.com/avatar/{hex32}?d=identicon"
            ))
            .as_deref(),
            Some("https://www.gravatar.com/avatar/0123456789abcdef0123456789abcdef?s=64&d=404")
        );

        let rejected = [
            "",
            "https://avatars.githubusercontent.com",
            "https://avatars.githubusercontent.com/",
            "http://avatars.githubusercontent.com/u/1",
            "https://evil.example/avatar.png",
            "https://avatars.githubusercontent.com.evil.example/u/1",
            "https://user:pass@avatars.githubusercontent.com/u/1",
            "https://avatars.githubusercontent.com:8443/u/1",
            "https://avatars.githubusercontent.com/u/../secret",
            "https://avatars.githubusercontent.com/u/%2e%2e/secret",
            "https://avatars.githubusercontent.com\\@evil.example/u/1",
            "https://github.com/-bad.png",
            "https://github.com/bad-.png",
            "https://github.com/octocat.svg",
            "https://www.gravatar.com/avatar/not-hex",
            "file:///etc/passwd",
            "data:image/png;base64,iVBORw0KGgo=",
        ];
        for url in rejected {
            assert!(
                avatar_request_url(url).is_none(),
                "expected rejection for {url}"
            );
        }
    }

    #[test]
    fn sniffs_only_allowed_raster_formats() {
        assert_eq!(sniff_avatar_mime(PNG_BYTES), Some("image/png"));
        assert_eq!(sniff_avatar_mime(JPEG_BYTES), Some("image/jpeg"));
        assert_eq!(sniff_avatar_mime(GIF_BYTES), Some("image/gif"));
        assert_eq!(sniff_avatar_mime(WEBP_BYTES), Some("image/webp"));
        assert_eq!(
            sniff_avatar_mime(b"<svg xmlns='http://www.w3.org/2000/svg'/>"),
            None
        );
        assert_eq!(sniff_avatar_mime(b"<html>not an image</html>"), None);
        assert_eq!(sniff_avatar_mime(b""), None);
        assert_eq!(sniff_avatar_mime(b"RIFF\x10\x00\x00\x00WAVEfmt "), None);
    }

    #[test]
    fn avatar_url_validates_fields_fetches_caches_and_blocks_untrusted_hosts() {
        let root = PathBuf::from("/repo");
        let mut store = AvatarStore::default();
        let mut gh_calls = 0usize;
        let mut fetch_urls: Vec<String> = Vec::new();

        // Reject invalid logins and unexpected fields (including version).
        for bad in [
            json!({"action": "avatarUrl", "project": "/repo", "login": "-bad"}),
            json!({"action": "avatarUrl", "project": "/repo", "login": "bad/login"}),
            json!({"action": "avatarUrl", "project": "/repo", "login": "[bot]"}),
            json!({"action": "avatarUrl", "project": "/repo", "login": "octocat", "version": 1}),
            json!({"action": "avatarUrl", "project": "/repo", "login": "octocat", "extra": true}),
        ] {
            let res = store.handle_avatar_url(
                &root,
                &bad,
                1_000,
                "needs_host",
                &mut |_, _, _, _| unreachable!("gh must not run on invalid input"),
                &mut |_, _| unreachable!("avatar fetch must not run on invalid input"),
            );
            assert_eq!(res, Err("invalid_request"));
        }

        // Successful lookup + fetch + cache hit.
        let req = json!({"action": "avatarUrl", "project": "/repo", "login": "octocat"});
        let res1 = store
            .handle_avatar_url(
                &root,
                &req,
                1_000,
                "needs_host",
                &mut |_, tool, args, input| {
                    gh_calls += 1;
                    assert_eq!(tool, "gh");
                    assert_eq!(args, ["api", "--hostname", "github.com", "users/octocat"]);
                    assert!(input.is_none());
                    Ok(
                        r#"{"avatar_url":"https://avatars.githubusercontent.com/u/1?v=4"}"#
                            .to_owned(),
                    )
                },
                &mut |_, url| {
                    fetch_urls.push(url.to_owned());
                    Ok(PNG_BYTES.to_vec())
                },
            )
            .expect("octocat avatar");
        let expected_data = format!(
            "data:image/png;base64,{}",
            BASE64_STANDARD.encode(PNG_BYTES)
        );
        assert_eq!(res1, json!({"login": "octocat", "avatar": expected_data}));
        assert_eq!(gh_calls, 1);
        assert_eq!(
            fetch_urls,
            vec!["https://avatars.githubusercontent.com/u/1?v=4&s=64"]
        );

        // Second call hits both login-URL cache and picture cache.
        let res2 = store
            .handle_avatar_url(
                &root,
                &req,
                2_000,
                "needs_host",
                &mut |_, _, _, _| unreachable!("gh cache should serve second call"),
                &mut |_, _| unreachable!("picture cache should serve second call"),
            )
            .expect("cached octocat avatar");
        assert_eq!(res2, res1);

        // Untrusted host from gh is blocked without invoking avatar fetch.
        let evil_req = json!({"action": "avatarUrl", "project": "/repo", "login": "eviluser"});
        let evil_res = store
            .handle_avatar_url(
                &root,
                &evil_req,
                3_000,
                "needs_host",
                &mut |_, _, _, _| {
                    Ok(r#"{"avatar_url":"https://evil.example.test/avatar.png"}"#.to_owned())
                },
                &mut |_, _| unreachable!("must not fetch untrusted host"),
            )
            .expect("blocked avatar");
        assert_eq!(evil_res, json!({"login": "eviluser", "avatar": null}));

        // Missing avatar_url returns null without fetching.
        let ghost_req = json!({"action": "avatarUrl", "project": "/repo", "login": "ghost"});
        let ghost_res = store
            .handle_avatar_url(
                &root,
                &ghost_req,
                4_000,
                "needs_host",
                &mut |_, _, _, _| Ok(r#"{"avatar_url":null}"#.to_owned()),
                &mut |_, _| unreachable!("must not fetch null avatar"),
            )
            .expect("ghost avatar");
        assert_eq!(ghost_res, json!({"login": "ghost", "avatar": null}));

        // Forge errors map cleanly to safe wire codes and are not cached.
        let err_req = json!({"action": "avatarUrl", "project": "/repo", "login": "signedout"});
        let err_auth = store.handle_avatar_url(
            &root,
            &err_req,
            5_000,
            "needs_host",
            &mut |_, _, _, _| Err("auth_required"),
            &mut |_, _| unreachable!(),
        );
        assert_eq!(err_auth, Err("auth_required"));
        let err_missing = store.handle_avatar_url(
            &root,
            &err_req,
            6_000,
            "needs_host",
            &mut |_, _, _, _| Err("tool_missing"),
            &mut |_, _| unreachable!(),
        );
        assert_eq!(err_missing, Err("request_failed"));
    }

    #[test]
    fn commit_avatar_enforces_size_type_backoff_and_capability_map() {
        let root = PathBuf::from("/repo");
        let mut store = AvatarStore::default();
        let key_ok = "0123456789abcdef";
        let key_bad_type = "fedcba9876543210";
        let key_evil = "aaaaaaaaaaaaaaaa";
        let mut map = HashMap::new();
        map.insert(
            key_ok.to_owned(),
            "https://avatars.githubusercontent.com/u/12345?s=64".to_owned(),
        );
        map.insert(
            key_bad_type.to_owned(),
            "https://github.com/octocat.png".to_owned(),
        );
        map.insert(
            key_evil.to_owned(),
            "https://evil.example/steal.png".to_owned(),
        );

        // Invalid key rejected.
        let bad = store.handle_commit_avatar(
            &root,
            &json!({"action": "commitAvatar", "project": "/repo", "version": 1, "key": "not-hex"}),
            Some(&map),
            1_000,
            "needs_host",
            &mut |_, _| unreachable!(),
        );
        assert_eq!(bad, Err("invalid_request"));

        // Unknown key returns null without fetching.
        let unknown = store
            .handle_commit_avatar(
                &root,
                &json!({"action": "commitAvatar", "project": "/repo", "version": 1, "key": "0000000000000000"}),
                Some(&map),
                1_000,
                "needs_host",
                    &mut |_, _| unreachable!(),
            )
            .expect("unknown key");
        assert_eq!(unknown, json!({"key": "0000000000000000", "avatar": null}));

        // Untrusted URL in map is never fetched.
        let evil = store
            .handle_commit_avatar(
                &root,
                &json!({"action": "commitAvatar", "project": "/repo", "version": 1, "key": key_evil}),
                Some(&map),
                1_000,
                "needs_host",
                    &mut |_, _| unreachable!(),
            )
            .expect("evil url");
        assert_eq!(evil, json!({"key": key_evil, "avatar": null}));

        // Oversized payload (> 512 KiB) is rejected and backed off for 30s; exact 512 KiB succeeds after TTL.
        let req_ok =
            json!({"action": "commitAvatar", "project": "/repo", "version": 1, "key": key_ok});
        let mut calls = 0usize;
        let over = store
            .handle_commit_avatar(
                &root,
                &req_ok,
                Some(&map),
                10_000,
                "needs_host",
                &mut |_, url| {
                    calls += 1;
                    assert_eq!(url, "https://avatars.githubusercontent.com/u/12345?s=64");
                    let mut buf = vec![0u8; MAX_AVATAR_BYTES + 1];
                    buf[..PNG_BYTES.len()].copy_from_slice(PNG_BYTES);
                    Ok(buf)
                },
            )
            .expect("oversized");
        assert_eq!(over, json!({"key": key_ok, "avatar": null}));
        assert_eq!(calls, 1);

        // Within failure backoff TTL: no retry.
        let backed_off = store
            .handle_commit_avatar(
                &root,
                &req_ok,
                Some(&map),
                10_000 + AVATAR_FAILURE_TTL_MS - 1,
                "needs_host",
                &mut |_, _| unreachable!("should respect 30s backoff"),
            )
            .expect("backoff");
        assert_eq!(backed_off, json!({"key": key_ok, "avatar": null}));

        // After TTL expires, exact 512 KiB PNG succeeds.
        let exact_ok = store
            .handle_commit_avatar(
                &root,
                &req_ok,
                Some(&map),
                10_000 + AVATAR_FAILURE_TTL_MS,
                "needs_host",
                &mut |_, _| {
                    calls += 1;
                    let mut buf = vec![0u8; MAX_AVATAR_BYTES];
                    buf[..PNG_BYTES.len()].copy_from_slice(PNG_BYTES);
                    Ok(buf)
                },
            )
            .expect("exact 512 KiB");
        assert!(
            exact_ok["avatar"]
                .as_str()
                .is_some_and(|s| s.starts_with("data:image/png;base64,"))
        );
        assert_eq!(calls, 2);

        // Non-image bytes (e.g. SVG) are rejected and backed off; WebP succeeds after TTL.
        let req_bad_type = json!({
            "action": "commitAvatar",
            "project": "/repo",
            "version": 1,
            "key": key_bad_type,
        });
        let svg_res = store
            .handle_commit_avatar(
                &root,
                &req_bad_type,
                Some(&map),
                20_000,
                "needs_host",
                &mut |_, url| {
                    assert_eq!(url, "https://github.com/octocat.png?size=64");
                    Ok(b"<svg></svg>".to_vec())
                },
            )
            .expect("svg rejected");
        assert_eq!(svg_res, json!({"key": key_bad_type, "avatar": null}));

        let webp_res = store
            .handle_commit_avatar(
                &root,
                &req_bad_type,
                Some(&map),
                20_000 + AVATAR_FAILURE_TTL_MS,
                "needs_host",
                &mut |_, _| Ok(WEBP_BYTES.to_vec()),
            )
            .expect("webp ok");
        assert_eq!(
            webp_res,
            json!({
                "key": key_bad_type,
                "avatar": format!("data:image/webp;base64,{}", BASE64_STANDARD.encode(WEBP_BYTES))
            })
        );

        // 404 miss uses the longer 10-minute backoff TTL, and needs_host propagates directly.
        let key_miss = "1111111111111111";
        let hex64 = "a".repeat(64);
        map.insert(
            key_miss.to_owned(),
            format!("https://www.gravatar.com/avatar/{hex64}?d=monsterid"),
        );
        let req_miss =
            json!({"action": "commitAvatar", "project": "/repo", "version": 1, "key": key_miss});
        let miss = store
            .handle_commit_avatar(
                &root,
                &req_miss,
                Some(&map),
                30_000,
                "needs_host",
                &mut |_, url| {
                    assert_eq!(
                        url,
                        format!("https://www.gravatar.com/avatar/{hex64}?s=64&d=404")
                    );
                    Err("not_found")
                },
            )
            .expect("404 miss");
        assert_eq!(miss, json!({"key": key_miss, "avatar": null}));

        // Still backed off well past the 30s failure TTL (under 10m miss TTL).
        let still_missed = store
            .handle_commit_avatar(
                &root,
                &req_miss,
                Some(&map),
                30_000 + AVATAR_MISS_TTL_MS - 1,
                "needs_host",
                &mut |_, _| unreachable!("should respect 10m 404 miss backoff"),
            )
            .expect("still missed");
        assert_eq!(still_missed, json!({"key": key_miss, "avatar": null}));

        // After 10m miss TTL, needs_host propagates untouched to caller.
        let host_fallback = store.handle_commit_avatar(
            &root,
            &req_miss,
            Some(&map),
            30_000 + AVATAR_MISS_TTL_MS,
            "needs_host",
            &mut |_, _| Err("needs_host"),
        );
        assert_eq!(host_fallback, Err("needs_host"));
    }
}
