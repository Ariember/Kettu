//! OpenSSH `known_hosts` parsing, wildcard/negation/`|1|` HMAC-SHA1 matching, trust evaluation,
//! and atomic `0600` updates to `<profile>/ssh-known-hosts`.
//!
//! Mirrors `src/host-services/ssh-known-hosts.ts`. Never modifies the user's `~/.ssh/known_hosts`.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::transport::transfer::format_host_key_fingerprint;

use super::vault::{
    OPERATION_RESTRICTED, decode_lenient_base64, is_symlink_or_reparse, is_valid_algorithm,
    is_valid_base64_blob, read_checked_file, write_file_atomic,
};

pub(super) const MAX_KNOWN_HOSTS_BYTES: u64 = 16 * 1024 * 1024;
const INVALID_REQUEST: &str = "invalid_request";
const REQUEST_FAILED: &str = "request_failed";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum KnownHostMarker {
    CertAuthority,
    Revoked,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct KnownHostEntry {
    pub(crate) marker: Option<KnownHostMarker>,
    pub(crate) host_patterns: String,
    pub(crate) algorithm: String,
    pub(crate) public_key_base64: String,
    pub(crate) fingerprint: String,
    pub(crate) source_file: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum KnownHostsDecision {
    Trusted {
        trust_source: &'static str,
        trusted_file: String,
        algorithm: String,
        fingerprint: String,
        public_key_base64: String,
    },
    Changed {
        expected_algorithm: String,
        expected_fingerprint: String,
        expected_file: String,
        expected_in_user_file: bool,
    },
    Revoked {
        expected_file: String,
    },
    Unknown,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct KnownHostsSummary {
    pub(crate) user_matches: Vec<KnownHostEntry>,
    pub(crate) kettu_matches: Vec<KnownHostEntry>,
    pub(crate) revoked_matches: Vec<KnownHostEntry>,
}

/// RAII cleanup guard for ephemeral `known_hosts` files created during probes.
pub(crate) struct TempFileGuard {
    paths: Vec<PathBuf>,
}

impl TempFileGuard {
    pub(crate) fn new() -> Self {
        Self { paths: Vec::new() }
    }

    pub(crate) fn push(&mut self, path: PathBuf) {
        self.paths.push(path);
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        for path in &self.paths {
            let _ = fs::remove_file(path);
        }
    }
}

pub(crate) fn ssh_known_hosts_file(profile: &Path) -> PathBuf {
    profile.join("ssh-known-hosts")
}

pub(crate) fn default_user_known_hosts_files(home: &Path) -> Vec<PathBuf> {
    let ssh_dir = home.join(".ssh");
    vec![ssh_dir.join("known_hosts"), ssh_dir.join("known_hosts2")]
}

pub(crate) fn format_known_hosts_host_pattern_with_alias(
    hostname: &str,
    port: u16,
    host_key_alias: Option<&str>,
) -> String {
    if let Some(alias) = host_key_alias.map(str::trim).filter(|s| !s.is_empty()) {
        return alias.to_ascii_lowercase();
    }
    super::vault::format_known_hosts_host_pattern(hostname, port)
}

pub(crate) fn fallback_known_hosts_host_pattern(
    hostname: &str,
    port: u16,
    host_key_alias: Option<&str>,
) -> Option<String> {
    if host_key_alias.is_some_and(|a| !a.trim().is_empty()) || port == 0 || port == 22 {
        return None;
    }
    let clean = hostname.trim().to_ascii_lowercase();
    let bare = clean
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(&clean);
    if bare.is_empty() {
        None
    } else {
        Some(bare.to_owned())
    }
}

fn default_fallback_host_pattern(host_pattern: &str) -> Option<String> {
    let lower = host_pattern.trim().to_ascii_lowercase();
    let rest = lower.strip_prefix('[')?;
    let (bare, port_str) = rest.split_once("]:")?;
    if bare.is_empty() || bare.contains(char::is_whitespace) {
        return None;
    }
    let port: u16 = port_str.parse().ok()?;
    if port == 0 || port == 22 {
        return None;
    }
    Some(bare.to_owned())
}

fn resolve_fallback_host_pattern(
    host_pattern: &str,
    fallback_host_pattern: Option<Option<&str>>,
) -> Option<String> {
    let candidate = match fallback_host_pattern {
        Some(None) => return None,
        Some(Some(explicit)) => explicit.trim().to_ascii_lowercase(),
        None => default_fallback_host_pattern(host_pattern)?,
    };
    if candidate.is_empty() || candidate == host_pattern.trim().to_ascii_lowercase() {
        None
    } else {
        Some(candidate)
    }
}

pub(crate) fn shorten_home_path(file_path: &str, home: &Path) -> String {
    let Some(home_str) = home.to_str() else {
        return file_path.to_owned();
    };
    if home_str.is_empty() {
        return file_path.to_owned();
    }
    if file_path == home_str {
        return "~".to_owned();
    }
    if let Some(rest) = file_path.strip_prefix(home_str)
        && (rest.starts_with('/') || rest.starts_with('\\'))
    {
        return format!("~{rest}");
    }
    file_path.to_owned()
}

fn wildcard_match(pattern: &str, value: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let v: Vec<char> = value.to_lowercase().chars().collect();
    let (mut pi, mut vi) = (0usize, 0usize);
    let mut star_idx: Option<usize> = None;
    let mut match_idx = 0usize;
    while vi < v.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == v[vi]) {
            pi += 1;
            vi += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            pi += 1;
            match_idx = vi;
        } else if let Some(star) = star_idx {
            pi = star + 1;
            match_idx += 1;
            vi = match_idx;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Evaluates an OpenSSH `|1|<salt_b64>|<hmac_sha1_b64>` hashed host token.
fn match_hashed_host(entry: &str, host_token: &str) -> bool {
    if !entry.starts_with("|1|") {
        return false;
    }
    let parts: Vec<&str> = entry.split('|').collect();
    if parts.len() != 4 {
        return false;
    }
    let salt_b64 = parts[2];
    let hash_b64 = parts[3];
    if salt_b64.is_empty() || hash_b64.is_empty() {
        return false;
    }
    let Some(salt) = decode_lenient_base64(salt_b64) else {
        return false;
    };
    if salt.is_empty() {
        return false;
    }
    let Some(expected) = decode_lenient_base64(hash_b64) else {
        return false;
    };
    if expected.len() != 20 {
        return false;
    }
    let lower = host_token.to_ascii_lowercase();
    let actual = hmac_sha1(&salt, lower.as_bytes());
    constant_time_eq(&actual, &expected)
}

pub(crate) fn match_known_hosts_pattern(pattern_list: &str, host_token: &str) -> bool {
    let target = host_token.trim().to_ascii_lowercase();
    if target.is_empty() {
        return false;
    }
    let mut matched = false;
    for raw in pattern_list.split(',') {
        let pattern = raw.trim();
        if pattern.is_empty() {
            continue;
        }
        if let Some(inner) = pattern.strip_prefix('!') {
            if !inner.is_empty() && wildcard_match(inner, &target) {
                return false;
            }
            continue;
        }
        if pattern.starts_with("|1|") {
            if match_hashed_host(pattern, &target) {
                matched = true;
            }
            continue;
        }
        if wildcard_match(pattern, &target) {
            matched = true;
        }
    }
    matched
}

pub(crate) fn parse_known_hosts_text(text: &str, source_file: &str) -> Vec<KnownHostEntry> {
    let mut entries = Vec::new();
    for raw_line in text.replace('\r', "").split('\n') {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let tokens: Vec<&str> = trimmed
            .split(|c| c == ' ' || c == '\t')
            .filter(|t| !t.is_empty())
            .collect();
        let (marker, idx) = match tokens.first().copied() {
            Some("@cert-authority") => (Some(KnownHostMarker::CertAuthority), 1),
            Some("@revoked") => (Some(KnownHostMarker::Revoked), 1),
            _ => (None, 0),
        };
        let (Some(host_patterns), Some(algorithm), Some(pub_b64)) = (
            tokens.get(idx).copied(),
            tokens.get(idx + 1).copied(),
            tokens.get(idx + 2).copied(),
        ) else {
            continue;
        };
        if !is_valid_algorithm(algorithm) || !is_valid_base64_blob(pub_b64) {
            continue;
        }
        let Some(buf) = decode_lenient_base64(pub_b64) else {
            continue;
        };
        if buf.len() < 8 {
            continue;
        }
        entries.push(KnownHostEntry {
            marker,
            host_patterns: host_patterns.to_owned(),
            algorithm: algorithm.to_owned(),
            public_key_base64: pub_b64.to_owned(),
            fingerprint: format_host_key_fingerprint(&buf),
            source_file: source_file.to_owned(),
        });
    }
    entries
}

fn read_bounded_known_hosts_text(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_KNOWN_HOSTS_BYTES {
        return None;
    }
    let file = File::open(path).ok()?;
    let fmeta = file.metadata().ok()?;
    if !fmeta.is_file() || fmeta.len() > MAX_KNOWN_HOSTS_BYTES {
        return None;
    }
    let mut bytes = Vec::with_capacity(fmeta.len().min(MAX_KNOWN_HOSTS_BYTES) as usize);
    file.take(MAX_KNOWN_HOSTS_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_KNOWN_HOSTS_BYTES {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn read_known_hosts_file_safe(path: &Path) -> Vec<KnownHostEntry> {
    let Some(text) = read_bounded_known_hosts_text(path) else {
        return Vec::new();
    };
    parse_known_hosts_text(&text, &path.to_string_lossy())
}

pub(crate) fn find_known_host_entries(
    host_pattern: &str,
    user_files: &[PathBuf],
    global_files: &[PathBuf],
    kettu_file: &Path,
) -> KnownHostsSummary {
    let mut summary = KnownHostsSummary::default();
    let mut seen_files: HashSet<PathBuf> = HashSet::new();

    let mut scan = |file: &Path, target: &mut Vec<KnownHostEntry>| {
        let key = fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
        if !seen_files.insert(key) {
            return;
        }
        for entry in read_known_hosts_file_safe(file) {
            if entry.marker == Some(KnownHostMarker::CertAuthority) {
                continue;
            }
            if !match_known_hosts_pattern(&entry.host_patterns, host_pattern) {
                continue;
            }
            if entry.marker == Some(KnownHostMarker::Revoked) {
                summary.revoked_matches.push(entry);
            } else {
                target.push(entry);
            }
        }
    };

    for file in user_files {
        scan(file, &mut summary.user_matches);
    }
    for file in global_files {
        scan(file, &mut summary.user_matches);
    }
    scan(kettu_file, &mut summary.kettu_matches);
    summary
}

fn evaluate_known_hosts_summary(
    summary: &KnownHostsSummary,
    received: Option<(&str, &str)>,
    extra_revoked: Option<&HashSet<String>>,
) -> KnownHostsDecision {
    if let Some((rec_algo, rec_fp)) = received {
        if let Some(revoked) = summary
            .revoked_matches
            .iter()
            .find(|e| e.fingerprint == rec_fp)
        {
            return KnownHostsDecision::Revoked {
                expected_file: revoked.source_file.clone(),
            };
        }
        if let Some(user_hit) = summary
            .user_matches
            .iter()
            .find(|e| e.fingerprint == rec_fp)
        {
            return KnownHostsDecision::Trusted {
                trust_source: "user_known_hosts",
                trusted_file: user_hit.source_file.clone(),
                algorithm: user_hit.algorithm.clone(),
                fingerprint: user_hit.fingerprint.clone(),
                public_key_base64: user_hit.public_key_base64.clone(),
            };
        }
        if let Some(kettu_hit) = summary
            .kettu_matches
            .iter()
            .find(|e| e.fingerprint == rec_fp)
        {
            return KnownHostsDecision::Trusted {
                trust_source: "kettu_known_hosts",
                trusted_file: kettu_hit.source_file.clone(),
                algorithm: kettu_hit.algorithm.clone(),
                fingerprint: kettu_hit.fingerprint.clone(),
                public_key_base64: kettu_hit.public_key_base64.clone(),
            };
        }
        let conflict_kettu = summary
            .kettu_matches
            .iter()
            .find(|e| e.algorithm == rec_algo);
        let conflict_user = summary
            .user_matches
            .iter()
            .find(|e| e.algorithm == rec_algo);
        let conflict = conflict_kettu
            .map(|e| (e, false))
            .or_else(|| conflict_user.map(|e| (e, true)))
            .or_else(|| summary.kettu_matches.first().map(|e| (e, false)))
            .or_else(|| summary.user_matches.first().map(|e| (e, true)));
        if let Some((entry, in_user)) = conflict {
            return KnownHostsDecision::Changed {
                expected_algorithm: entry.algorithm.clone(),
                expected_fingerprint: entry.fingerprint.clone(),
                expected_file: entry.source_file.clone(),
                expected_in_user_file: in_user,
            };
        }
        return KnownHostsDecision::Unknown;
    }

    let mut revoked_fps: HashSet<&str> = summary
        .revoked_matches
        .iter()
        .map(|e| e.fingerprint.as_str())
        .collect();
    if let Some(extra) = extra_revoked {
        for fp in extra {
            revoked_fps.insert(fp.as_str());
        }
    }
    let valid_user: Vec<&KnownHostEntry> = summary
        .user_matches
        .iter()
        .filter(|e| !revoked_fps.contains(e.fingerprint.as_str()))
        .collect();
    let valid_kettu: Vec<&KnownHostEntry> = summary
        .kettu_matches
        .iter()
        .filter(|e| !revoked_fps.contains(e.fingerprint.as_str()))
        .collect();

    if !valid_kettu.is_empty() && !valid_user.is_empty() {
        let kettu_fps: HashSet<&str> = valid_kettu.iter().map(|e| e.fingerprint.as_str()).collect();
        let user_shares_key = valid_user
            .iter()
            .any(|e| kettu_fps.contains(e.fingerprint.as_str()));
        if !user_shares_key {
            let first = valid_kettu[0];
            return KnownHostsDecision::Trusted {
                trust_source: "kettu_known_hosts",
                trusted_file: first.source_file.clone(),
                algorithm: first.algorithm.clone(),
                fingerprint: first.fingerprint.clone(),
                public_key_base64: first.public_key_base64.clone(),
            };
        }
    }
    if let Some(first) = valid_user.first() {
        return KnownHostsDecision::Trusted {
            trust_source: "user_known_hosts",
            trusted_file: first.source_file.clone(),
            algorithm: first.algorithm.clone(),
            fingerprint: first.fingerprint.clone(),
            public_key_base64: first.public_key_base64.clone(),
        };
    }
    if let Some(first) = valid_kettu.first() {
        return KnownHostsDecision::Trusted {
            trust_source: "kettu_known_hosts",
            trusted_file: first.source_file.clone(),
            algorithm: first.algorithm.clone(),
            fingerprint: first.fingerprint.clone(),
            public_key_base64: first.public_key_base64.clone(),
        };
    }
    KnownHostsDecision::Unknown
}

pub(crate) fn evaluate_known_hosts_trust(
    host_pattern: &str,
    fallback_host_pattern: Option<Option<&str>>,
    user_files: &[PathBuf],
    global_files: &[PathBuf],
    kettu_file: &Path,
    received_key: Option<(&str, &str)>,
) -> KnownHostsDecision {
    let primary = find_known_host_entries(host_pattern, user_files, global_files, kettu_file);
    let primary_decision = evaluate_known_hosts_summary(&primary, received_key, None);
    if primary_decision != KnownHostsDecision::Unknown {
        return primary_decision;
    }
    let Some(fallback_host) = resolve_fallback_host_pattern(host_pattern, fallback_host_pattern)
    else {
        return primary_decision;
    };
    let fallback = find_known_host_entries(&fallback_host, user_files, global_files, kettu_file);
    let primary_revoked: HashSet<String> = primary
        .revoked_matches
        .iter()
        .map(|e| e.fingerprint.clone())
        .collect();
    let fallback_decision =
        evaluate_known_hosts_summary(&fallback, received_key, Some(&primary_revoked));
    if received_key.is_some() && matches!(fallback_decision, KnownHostsDecision::Changed { .. }) {
        return KnownHostsDecision::Unknown;
    }
    fallback_decision
}

/// Atomically adds or replaces an entry in `<profile>/ssh-known-hosts` (`0600` on Unix).
pub(crate) fn upsert_kettu_known_host(
    kettu_file: &Path,
    host_pattern: &str,
    algorithm: &str,
    public_key_base64: &str,
    replace: bool,
) -> Result<(String, String), &'static str> {
    let host_pattern = host_pattern.trim().to_ascii_lowercase();
    let algorithm = algorithm.trim();
    let public_key_base64 = public_key_base64.trim();

    if host_pattern.is_empty()
        || host_pattern
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '#')
    {
        return Err(INVALID_REQUEST);
    }
    if !is_valid_algorithm(algorithm) || !is_valid_base64_blob(public_key_base64) {
        return Err(INVALID_REQUEST);
    }
    let key_buf = decode_lenient_base64(public_key_base64).ok_or(INVALID_REQUEST)?;
    if key_buf.len() < 8 {
        return Err(INVALID_REQUEST);
    }
    let fingerprint = format_host_key_fingerprint(&key_buf);

    let existing_text = match read_checked_file(kettu_file, MAX_KNOWN_HOSTS_BYTES) {
        Ok(Some(bytes)) => String::from_utf8(bytes).map_err(|_| REQUEST_FAILED)?,
        Ok(None) => String::new(),
        Err(OPERATION_RESTRICTED) => return Err(OPERATION_RESTRICTED),
        Err(_) => return Err(REQUEST_FAILED),
    };
    let source_name = kettu_file.to_string_lossy();
    let mut kept = Vec::new();
    for raw_line in existing_text.replace('\r', "").split('\n') {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('#') {
            kept.push(raw_line.to_owned());
            continue;
        }
        let parsed = parse_known_hosts_text(raw_line, &source_name);
        let Some(entry) = parsed.first() else {
            kept.push(raw_line.to_owned());
            continue;
        };
        if entry.marker.is_none()
            && match_known_hosts_pattern(&entry.host_patterns, &host_pattern)
            && (replace || entry.algorithm == algorithm || entry.fingerprint == fingerprint)
        {
            continue;
        }
        kept.push(raw_line.to_owned());
    }

    kept.push(format!("{host_pattern} {algorithm} {public_key_base64}"));
    let mut out = kept.join("\n");
    out.push('\n');
    write_file_atomic(kettu_file, out.as_bytes())?;
    Ok((algorithm.to_owned(), fingerprint))
}

pub(crate) fn format_user_known_hosts_option(files: &[PathBuf]) -> String {
    let cleaned: Vec<String> = files
        .iter()
        .filter_map(|f| f.to_str())
        .map(|s| {
            s.trim()
                .chars()
                .filter(|&c| !matches!(c, '\0' | '\r' | '\n' | '"'))
                .collect::<String>()
        })
        .filter(|s| !s.is_empty())
        .map(|s| {
            if s.chars().any(char::is_whitespace) {
                format!("\"{s}\"")
            } else {
                s
            }
        })
        .collect();
    if cleaned.is_empty() {
        "none".to_owned()
    } else {
        cleaned.join(" ")
    }
}

pub(crate) fn build_effective_known_hosts_files(
    host_pattern: &str,
    user_files: &[PathBuf],
    global_files: &[PathBuf],
    kettu_file: &Path,
    runtime_dir: &Path,
    guard: &mut TempFileGuard,
) -> Result<Vec<PathBuf>, &'static str> {
    let summary = find_known_host_entries(host_pattern, user_files, global_files, kettu_file);
    let kettu_fps: HashSet<&str> = summary
        .kettu_matches
        .iter()
        .map(|e| e.fingerprint.as_str())
        .collect();
    let has_user_conflict = !summary.kettu_matches.is_empty()
        && summary
            .user_matches
            .iter()
            .any(|u| !kettu_fps.contains(u.fingerprint.as_str()));

    if !has_user_conflict {
        let mut out = user_files.to_vec();
        out.push(kettu_file.to_path_buf());
        return Ok(out);
    }

    let mut filtered_lines = Vec::new();
    for file in user_files {
        let Some(text) = read_bounded_known_hosts_text(file) else {
            continue;
        };
        let file_name = file.to_string_lossy();
        for raw_line in text.replace('\r', "").split('\n') {
            let trimmed = raw_line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let parsed = parse_known_hosts_text(raw_line, &file_name);
            if let Some(entry) = parsed.first()
                && entry.marker.is_none()
                && match_known_hosts_pattern(&entry.host_patterns, host_pattern)
                && !kettu_fps.contains(entry.fingerprint.as_str())
            {
                continue;
            }
            filtered_lines.push(raw_line.to_owned());
        }
    }

    create_private_dir(runtime_dir)?;
    let mut nonce = [0u8; 6];
    getrandom::fill(&mut nonce).map_err(|_| REQUEST_FAILED)?;
    let mut hex = String::with_capacity(12);
    for b in nonce {
        hex.push_str(&format!("{b:02x}"));
    }
    let view_file = runtime_dir.join(format!("kh-{hex}"));
    let content = if filtered_lines.is_empty() {
        String::new()
    } else {
        format!("{}\n", filtered_lines.join("\n"))
    };
    write_file_atomic(&view_file, content.as_bytes())?;
    guard.push(view_file.clone());

    Ok(vec![view_file, kettu_file.to_path_buf()])
}

pub(crate) fn create_private_dir(dir: &Path) -> Result<(), &'static str> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(OPERATION_RESTRICTED);
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if (meta.permissions().mode() & 0o077) != 0 {
                    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
                        .map_err(|_| REQUEST_FAILED)?;
                }
            }
            return Ok(());
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(REQUEST_FAILED),
    }

    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir).map_err(|_| REQUEST_FAILED)?;
    let meta = fs::symlink_metadata(dir).map_err(|_| REQUEST_FAILED)?;
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return Err(OPERATION_RESTRICTED);
    }
    Ok(())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Pure-Rust RFC 3174 SHA-1 used exclusively for OpenSSH `known_hosts` `|1|` HMAC-SHA1 matching.
fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 80];
    for chunk in msg.chunks_exact(64) {
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

pub(crate) fn hmac_sha1(key: &[u8], data: &[u8]) -> [u8; 20] {
    let mut block_key = [0u8; 64];
    if key.len() > 64 {
        let hashed = sha1_digest(key);
        block_key[..20].copy_from_slice(&hashed);
    } else {
        block_key[..key.len()].copy_from_slice(key);
    }
    let mut inner = Vec::with_capacity(64 + data.len());
    for &b in &block_key {
        inner.push(b ^ 0x36);
    }
    inner.extend_from_slice(data);
    let inner_hash = sha1_digest(&inner);

    let mut outer = [0u8; 64 + 20];
    for (i, &b) in block_key.iter().enumerate() {
        outer[i] = b ^ 0x5c;
    }
    outer[64..].copy_from_slice(&inner_hash);
    sha1_digest(&outer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use tempfile::tempdir;

    fn make_key(seed: u8) -> (String, String) {
        let algo = b"ssh-ed25519";
        let mut blob = Vec::new();
        blob.extend_from_slice(&(algo.len() as u32).to_be_bytes());
        blob.extend_from_slice(algo);
        blob.extend_from_slice(&32u32.to_be_bytes());
        blob.extend_from_slice(&[seed; 32]);
        (STANDARD.encode(&blob), format_host_key_fingerprint(&blob))
    }

    fn hash_host(token: &str) -> String {
        let salt = b"0123456789abcdef0123";
        let mac = hmac_sha1(salt, token.to_ascii_lowercase().as_bytes());
        format!("|1|{}|{}", STANDARD.encode(salt), STANDARD.encode(mac))
    }

    #[test]
    fn non22_fallback_host_key_alias_revoked_and_roquiet_parity() {
        let dir = tempdir().unwrap();
        let (k1_b64, k1_fp) = make_key(1);
        let (k2_b64, k2_fp) = make_key(2);
        let user_kh = dir.path().join("user_kh");
        let kettu_kh = ssh_known_hosts_file(dir.path());
        let hashed_bare = hash_host("hashed-non22.local");

        fs::write(
            &user_kh,
            format!(
                "10.0.1.11 ssh-ed25519 {k1_b64}\n\
                 {hashed_bare} ssh-ed25519 {k1_b64}\n\
                 ::1 ssh-ed25519 {k1_b64}\n\
                 [10.0.1.20]:2222 ssh-ed25519 {k2_b64}\n\
                 10.0.1.20 ssh-ed25519 {k1_b64}\n\
                 @revoked revoked-bare.local ssh-ed25519 {k1_b64}\n\
                 @revoked [10.0.1.30]:2222 ssh-ed25519 {k1_b64}\n\
                 10.0.1.30 ssh-ed25519 {k1_b64}\n"
            ),
        )
        .unwrap();

        // Bare hostname fallback works without and with matching received key.
        assert!(matches!(
            evaluate_known_hosts_trust(
                &format_known_hosts_host_pattern_with_alias("10.0.1.11", 2222, None),
                Some(fallback_known_hosts_host_pattern("10.0.1.11", 2222, None).as_deref()),
                std::slice::from_ref(&user_kh),
                &[],
                &kettu_kh,
                Some(("ssh-ed25519", &k1_fp)),
            ),
            KnownHostsDecision::Trusted {
                trust_source: "user_known_hosts",
                ref fingerprint,
                ..
            } if fingerprint == &k1_fp
        ));

        // Mismatching bare hostname stays Unknown (OpenSSH ROQUIET), not Changed.
        assert_eq!(
            evaluate_known_hosts_trust(
                "[10.0.1.11]:2222",
                None,
                std::slice::from_ref(&user_kh),
                &[],
                &kettu_kh,
                Some(("ssh-ed25519", &k2_fp)),
            ),
            KnownHostsDecision::Unknown
        );

        // Hashed bare fallback and IPv6 fallback match.
        assert!(matches!(
            evaluate_known_hosts_trust(
                "[hashed-non22.local]:2222",
                None,
                std::slice::from_ref(&user_kh),
                &[],
                &kettu_kh,
                Some(("ssh-ed25519", &k1_fp)),
            ),
            KnownHostsDecision::Trusted { .. }
        ));
        assert!(matches!(
            evaluate_known_hosts_trust(
                &format_known_hosts_host_pattern_with_alias("::1", 2222, None),
                None,
                std::slice::from_ref(&user_kh),
                &[],
                &kettu_kh,
                None,
            ),
            KnownHostsDecision::Trusted { .. }
        ));

        // Explicit [host]:port takes precedence and reports Changed on mismatch.
        assert!(matches!(
            evaluate_known_hosts_trust(
                "[10.0.1.20]:2222",
                None,
                std::slice::from_ref(&user_kh),
                &[],
                &kettu_kh,
                Some(("ssh-ed25519", &k1_fp)),
            ),
            KnownHostsDecision::Changed {
                ref expected_fingerprint,
                expected_in_user_file: true,
                ..
            } if expected_fingerprint == &k2_fp
        ));

        // HostKeyAlias disables bare fallback even when alias looks bracketed.
        assert_eq!(
            evaluate_known_hosts_trust(
                &format_known_hosts_host_pattern_with_alias(
                    "10.0.1.11",
                    2222,
                    Some("[10.0.1.11]:2222")
                ),
                Some(
                    fallback_known_hosts_host_pattern("10.0.1.11", 2222, Some("[10.0.1.11]:2222"))
                        .as_deref()
                ),
                std::slice::from_ref(&user_kh),
                &[],
                &kettu_kh,
                None,
            ),
            KnownHostsDecision::Unknown
        );

        // Revoked entries on bare or bracketed hosts are never trusted.
        assert!(matches!(
            evaluate_known_hosts_trust(
                "[revoked-bare.local]:2222",
                None,
                std::slice::from_ref(&user_kh),
                &[],
                &kettu_kh,
                Some(("ssh-ed25519", &k1_fp)),
            ),
            KnownHostsDecision::Revoked { .. }
        ));
        assert_eq!(
            evaluate_known_hosts_trust(
                "[10.0.1.30]:2222",
                None,
                std::slice::from_ref(&user_kh),
                &[],
                &kettu_kh,
                None,
            ),
            KnownHostsDecision::Unknown
        );
    }

    #[test]
    fn upsert_and_effective_known_hosts_filter_conflicts_without_mutating_user_file() {
        let dir = tempdir().unwrap();
        let (old_b64, _) = make_key(10);
        let (new_b64, new_fp) = make_key(20);
        let (bastion_b64, _) = make_key(30);
        let user_kh = dir.path().join("known_hosts");
        let kettu_kh = ssh_known_hosts_file(dir.path());
        let runtime_dir = dir.path().join("rt");

        let user_before =
            format!("bastion ssh-ed25519 {bastion_b64}\nrunner-01 ssh-ed25519 {old_b64}\n");
        fs::write(&user_kh, &user_before).unwrap();

        // Rejects control characters in host_pattern and empty hashed salts.
        assert_eq!(
            upsert_kettu_known_host(&kettu_kh, "bad\nhost", "ssh-ed25519", &new_b64, false),
            Err(INVALID_REQUEST)
        );
        assert!(!match_known_hosts_pattern(
            "|1|==|AAAAAAAAAAAAAAAAAAAAAAAAAAA=",
            "runner-01"
        ));

        // Preserves @revoked marker lines when upserting a host key.
        fs::write(
            &kettu_kh,
            format!("@revoked runner-01 ssh-ed25519 {old_b64}\n"),
        )
        .unwrap();
        let (_, fp) =
            upsert_kettu_known_host(&kettu_kh, "runner-01", "ssh-ed25519", &new_b64, true).unwrap();
        assert_eq!(fp, new_fp);
        let saved_text = fs::read_to_string(&kettu_kh).unwrap();
        assert!(saved_text.contains("@revoked runner-01"));
        assert!(saved_text.contains(&new_b64));

        // Filtered effective view drops only conflicting runner-01 line, keeps bastion, cleans up on drop.
        let filtered_path = {
            let mut guard = TempFileGuard::new();
            let files = build_effective_known_hosts_files(
                "runner-01",
                std::slice::from_ref(&user_kh),
                &[],
                &kettu_kh,
                &runtime_dir,
                &mut guard,
            )
            .unwrap();
            assert_eq!(files.len(), 2);
            let filtered = fs::read_to_string(&files[0]).unwrap();
            assert!(filtered.contains("bastion "));
            assert!(!filtered.contains("runner-01 "));
            files[0].clone()
        };
        assert!(!filtered_path.exists());
        assert_eq!(fs::read_to_string(&user_kh).unwrap(), user_before);

        assert_eq!(
            format_user_known_hosts_option(&[
                PathBuf::from("/home/a/.ssh/known_hosts"),
                PathBuf::from("/home/a/My Dir/ssh-known-hosts"),
            ]),
            "/home/a/.ssh/known_hosts \"/home/a/My Dir/ssh-known-hosts\""
        );
    }
}
