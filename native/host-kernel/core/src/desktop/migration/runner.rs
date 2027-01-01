//! On-demand downloader, Ed25519 signature verifier, SHA-256 cache manager, and
//! isolated read-only child runner for `KettuAI/migrate` (`kettu-migrate.mjs`).
//!
//! Mirrors `src/agent-host/migration/migrator-runner.ts` and
//! `src/host-services/update-sources.ts`.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use jiff::Timestamp;
use ring::signature::{ED25519, UnparsedPublicKey};
use serde_json::{Value, json};

use crate::desktop::account::store::{
    check_profile_dir, ensure_private_dir, is_symlink_or_reparse, read_checked_file, sha256_hex,
    write_file_atomic,
};

use super::contract::{
    MIGRATOR_BUNDLE_FILENAME, MIGRATOR_GITHUB_URL, MIGRATOR_MANIFEST_FILENAME,
    MIGRATOR_MAX_BUNDLE_BYTES, MIGRATOR_MAX_MANIFEST_BYTES, MIGRATOR_MIN_VERSION,
    MIGRATOR_MIRROR_URL, MIGRATOR_SIGNATURE_FILENAME, MigrationCacheStatus, MigrationPlanV1,
    MigratorReleaseManifest, compare_semver, validate_migration_plan_v1,
    validate_migrator_manifest,
};
use super::secrets::sanitize_migration_plan_secrets;

pub const MIGRATE_KEYS: &[&str] = &[
    "MJoYcpOxmAXVVPk02V2PoX1MEwnomzKiPsH4s/M0thE=",
    "GmWrmNpiASq/PPyBnD1aheDlyS7vXB6XXQehjb/faAI=",
];
pub const MIGRATOR_SIGNED_NAME: &str = "kettu-migrate/manifest.json";

const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30);
const SCAN_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_STDOUT_BYTES: usize = 16 * 1024 * 1024;
const MAX_STDERR_BYTES: usize = 256 * 1024;
const MAX_SIGNATURE_BYTES: usize = 256;

const SAFE_CHILD_ENV_KEYS: &[&str] = &[
    "HOME",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "PATH",
    "PATHEXT",
    "APPDATA",
    "LOCALAPPDATA",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "TMPDIR",
    "TEMP",
    "TMP",
    "SystemRoot",
    "ComSpec",
    "LANG",
    "LC_ALL",
    "ORCA_DATA_DIR",
    "T3_DATA_DIR",
    "PASEO_HOME",
];

#[derive(Clone, Debug)]
struct SignedManifest {
    manifest: MigratorReleaseManifest,
    bytes: Vec<u8>,
    signature: Vec<u8>,
}

pub struct ScanOutput {
    pub plan: MigrationPlanV1,
    pub manifest: MigratorReleaseManifest,
    pub from_cache: bool,
}

pub fn cache_dir(profile: &Path) -> PathBuf {
    profile.join("cache").join("kettu-migrate")
}

/// Verifies an Ed25519 signature file (`<86 base64 chars>==\n?`) over
/// `"<signed_name>\n" + payload` under any key in `keys`.
pub fn verify_update_file(
    signed_name: &str,
    payload: &[u8],
    signature_file: &[u8],
    keys: &[&str],
) -> bool {
    let Ok(sig_text) = std::str::from_utf8(signature_file) else {
        return false;
    };
    let trimmed = sig_text.strip_suffix('\n').unwrap_or(sig_text);
    if trimmed.len() != 88 || !trimmed.ends_with("==") {
        return false;
    }
    if !trimmed[..86]
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
    {
        return false;
    }
    let Ok(sig_bytes) = STANDARD.decode(trimmed.as_bytes()) else {
        return false;
    };
    if sig_bytes.len() != 64 {
        return false;
    }
    let mut message = Vec::with_capacity(signed_name.len() + 1 + payload.len());
    message.extend_from_slice(signed_name.as_bytes());
    message.push(b'\n');
    message.extend_from_slice(payload);

    for raw_key in keys {
        let Ok(key_bytes) = STANDARD.decode(raw_key.as_bytes()) else {
            continue;
        };
        if key_bytes.len() != 32 {
            continue;
        }
        let verifier = UnparsedPublicKey::new(&ED25519, &key_bytes);
        if verifier.verify(&message, &sig_bytes).is_ok() {
            return true;
        }
    }
    false
}

fn trust_manifest(
    bytes: Vec<u8>,
    signature: Vec<u8>,
    keys: &[&str],
) -> Result<SignedManifest, &'static str> {
    if !verify_update_file(MIGRATOR_SIGNED_NAME, &bytes, &signature, keys) {
        return Err("untrusted_helper");
    }
    let parsed: Value = serde_json::from_slice(&bytes).map_err(|_| "untrusted_helper")?;
    let manifest = validate_migrator_manifest(&parsed).map_err(|_| "untrusted_helper")?;
    if compare_semver(&manifest.version, MIGRATOR_MIN_VERSION) == std::cmp::Ordering::Less {
        return Err("untrusted_helper");
    }
    Ok(SignedManifest {
        manifest,
        bytes,
        signature,
    })
}

fn matches_manifest(bundle: &[u8], manifest: &MigratorReleaseManifest) -> bool {
    bundle.len() == manifest.bundle.size_bytes && sha256_hex(bundle) == manifest.bundle.sha256
}

fn read_verified_cache(dir: &Path, keys: &[&str]) -> Option<SignedManifest> {
    let manifest_bytes = read_checked_file(
        &dir.join(MIGRATOR_MANIFEST_FILENAME),
        MIGRATOR_MAX_MANIFEST_BYTES as u64,
    )
    .ok()??;
    let sig_bytes = read_checked_file(
        &dir.join(MIGRATOR_SIGNATURE_FILENAME),
        MAX_SIGNATURE_BYTES as u64,
    )
    .ok()??;
    let bundle_bytes = read_checked_file(
        &dir.join(MIGRATOR_BUNDLE_FILENAME),
        MIGRATOR_MAX_BUNDLE_BYTES as u64,
    )
    .ok()??;
    let signed = trust_manifest(manifest_bytes, sig_bytes, keys).ok()?;
    if matches_manifest(&bundle_bytes, &signed.manifest) {
        Some(signed)
    } else {
        None
    }
}

fn format_mtime_iso(meta: &fs::Metadata) -> Option<String> {
    let modified = meta.modified().ok()?;
    let dur = modified.duration_since(UNIX_EPOCH).ok()?;
    let ms = i64::try_from(dur.as_millis()).ok()?;
    let ts = Timestamp::from_millisecond(ms).ok()?;
    Some(format!("{ts:.3}"))
}

pub fn get_cache_status(profile: &Path) -> MigrationCacheStatus {
    get_cache_status_with_keys(profile, MIGRATE_KEYS)
}

pub fn get_cache_status_with_keys(profile: &Path, keys: &[&str]) -> MigrationCacheStatus {
    if check_profile_dir(profile).is_err() {
        return MigrationCacheStatus::default();
    }
    let dir = cache_dir(profile);
    let bundle_path = dir.join(MIGRATOR_BUNDLE_FILENAME);
    let Ok(Some(bundle)) = read_checked_file(&bundle_path, MIGRATOR_MAX_BUNDLE_BYTES as u64) else {
        return MigrationCacheStatus::default();
    };
    let updated_at = fs::symlink_metadata(&bundle_path)
        .ok()
        .and_then(|m| format_mtime_iso(&m));
    let signed = read_verified_cache(&dir, keys);
    MigrationCacheStatus {
        cached: true,
        version: signed.as_ref().map(|s| s.manifest.version.clone()),
        size_bytes: bundle.len() as u64,
        sha256: Some(sha256_hex(&bundle)),
        verified: signed.is_some(),
        updated_at,
    }
}

pub fn clear_cache(profile: &Path) -> Result<bool, &'static str> {
    check_profile_dir(profile)?;
    let cache_parent = profile.join("cache");
    match fs::symlink_metadata(&cache_parent) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("operation_restricted");
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err("request_failed"),
    }
    let dir = cache_dir(profile);
    match fs::symlink_metadata(&dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err("operation_restricted");
            }
            if meta.is_dir() {
                fs::remove_dir_all(&dir).map_err(|_| "request_failed")?;
            } else {
                fs::remove_file(&dir).map_err(|_| "request_failed")?;
            }
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err("request_failed"),
    }
}

fn is_loopback_host(host: &str) -> bool {
    let clean = host.trim_matches(['[', ']']);
    clean.eq_ignore_ascii_case("localhost") || clean == "127.0.0.1" || clean == "::1"
}

fn release_urls(use_mirror: bool) -> Result<Vec<String>, &'static str> {
    if let Ok(own) = std::env::var("KETTU_MIGRATE_BASE_URL") {
        let trimmed = own.trim();
        if !trimmed.is_empty() {
            let parsed = reqwest::Url::parse(trimmed).map_err(|_| "invalid_request")?;
            let scheme = parsed.scheme();
            let host = parsed.host_str().unwrap_or("");
            let allowed = scheme == "https" || (scheme == "http" && is_loopback_host(host));
            if !allowed {
                return Err("invalid_request");
            }
            return Ok(vec![trimmed.trim_end_matches('/').to_owned()]);
        }
    }
    if use_mirror {
        Ok(vec![
            MIGRATOR_MIRROR_URL.to_owned(),
            MIGRATOR_GITHUB_URL.to_owned(),
        ])
    } else {
        Ok(vec![MIGRATOR_GITHUB_URL.to_owned()])
    }
}

fn download_bounded(
    client: &reqwest::blocking::Client,
    url: &str,
    max_bytes: usize,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, &'static str> {
    if cancel.load(Ordering::Acquire) {
        return Err("cancelled");
    }
    let resp = client
        .get(url)
        .header("Accept", "application/json, application/javascript, */*")
        .send()
        .map_err(|_| "network")?;
    if !resp.status().is_success() {
        return Err("network");
    }
    let mut out = Vec::new();
    let mut reader = resp.take((max_bytes as u64).saturating_add(1));
    let mut chunk = [0u8; 8192];
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err("cancelled");
        }
        let n = reader.read(&mut chunk).map_err(|_| "network")?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&chunk[..n]);
        if out.len() > max_bytes {
            return Err("untrusted_helper");
        }
    }
    Ok(out)
}

fn write_cache_atomic(
    profile: &Path,
    signed: &SignedManifest,
    bundle: &[u8],
) -> Result<(), &'static str> {
    let dir = cache_dir(profile);
    ensure_private_dir(profile, &dir)?;
    write_file_atomic(&dir.join(MIGRATOR_BUNDLE_FILENAME), bundle)?;
    write_file_atomic(&dir.join(MIGRATOR_MANIFEST_FILENAME), &signed.bytes)?;
    write_file_atomic(&dir.join(MIGRATOR_SIGNATURE_FILENAME), &signed.signature)?;
    Ok(())
}

fn resolve_node_command() -> PathBuf {
    if let Ok(explicit) = std::env::var("KETTU_NODE_PATH") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_file() {
                return p;
            }
        }
    }
    PathBuf::from(if cfg!(windows) { "node.exe" } else { "node" })
}

fn build_isolated_env() -> HashMap<String, String> {
    let mut out = HashMap::new();
    let process_env: Vec<(String, String)> = std::env::vars().collect();
    for &wanted in SAFE_CHILD_ENV_KEYS {
        let found = if cfg!(windows) {
            process_env
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(wanted))
                .map(|(_, v)| v.clone())
        } else {
            process_env
                .iter()
                .find(|(k, _)| k == wanted)
                .map(|(_, v)| v.clone())
        };
        if let Some(val) = found {
            out.insert(wanted.to_owned(), val);
        }
    }
    out
}

fn run_isolated_child(
    bundle_path: &Path,
    cwd: &Path,
    source: &str,
    source_dir: Option<&str>,
    cancel: &Arc<AtomicBool>,
) -> Result<String, &'static str> {
    if cancel.load(Ordering::Acquire) {
        return Err("cancelled");
    }
    let mut cmd = Command::new(resolve_node_command());
    cmd.arg(bundle_path)
        .arg("scan")
        .arg("--source")
        .arg(source)
        .arg("--json");
    if let Some(dir) = source_dir {
        cmd.arg("--source-dir").arg(dir);
    }
    cmd.current_dir(cwd)
        .env_clear()
        .envs(build_isolated_env())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd.spawn().map_err(|_| "request_failed")?;
    let stdout_pipe = child.stdout.take().ok_or("request_failed")?;
    let stderr_pipe = child.stderr.take().ok_or("request_failed")?;

    let stdout_handle = thread::spawn(move || -> Result<Vec<u8>, ()> {
        let mut buf = Vec::new();
        let mut reader = stdout_pipe.take((MAX_STDOUT_BYTES as u64).saturating_add(1));
        if reader.read_to_end(&mut buf).is_err() {
            return Err(());
        }
        if buf.len() > MAX_STDOUT_BYTES {
            return Err(());
        }
        Ok(buf)
    });

    let stderr_handle = thread::spawn(move || -> Vec<u8> {
        let mut buf = Vec::new();
        let _ = stderr_pipe
            .take(MAX_STDERR_BYTES as u64)
            .read_to_end(&mut buf);
        buf
    });

    let deadline = Instant::now() + SCAN_TIMEOUT;
    let status = loop {
        if cancel.load(Ordering::Acquire) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stdout_handle.join();
            let _ = stderr_handle.join();
            return Err("cancelled");
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    return Err("timeout");
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
                return Err("request_failed");
            }
        }
    };

    let _stderr = stderr_handle.join().unwrap_or_default();
    let stdout_bytes = stdout_handle
        .join()
        .map_err(|_| "request_failed")?
        .map_err(|_| "request_failed")?;
    if !status.success() {
        return Err("request_failed");
    }
    String::from_utf8(stdout_bytes).map_err(|_| "request_failed")
}

/// Ensures the signed migrator bundle is cached and runs an isolated read-only scan.
pub fn scan_source(
    profile: &Path,
    scan_id: &str,
    source: &str,
    source_dir: Option<&str>,
    use_mirror: bool,
    cancel: &Arc<AtomicBool>,
    mut on_progress: impl FnMut(Value),
) -> Result<ScanOutput, &'static str> {
    check_profile_dir(profile)?;
    let releases = release_urls(use_mirror)?;

    let emit_progress = |cb: &mut dyn FnMut(Value),
                         stage: &str,
                         percent: u32,
                         manifest: Option<&MigratorReleaseManifest>,
                         include_sha: bool,
                         message: Option<&str>| {
        let mut p = json!({
            "scanId": scan_id,
            "stage": stage,
            "source": source,
            "percent": percent,
        });
        if let Some(m) = manifest {
            p["version"] = json!(m.version);
            p["sizeBytes"] = json!(m.bundle.size_bytes);
            if include_sha {
                p["sha256Prefix"] = json!(&m.bundle.sha256[..m.bundle.sha256.len().min(8)]);
            }
        }
        if let Some(msg) = message {
            p["message"] = json!(msg);
        }
        cb(json!({
            "event": "migration.progress",
            "progress": p,
        }));
    };

    let run = (|| -> Result<ScanOutput, &'static str> {
        if cancel.load(Ordering::Acquire) {
            return Err("cancelled");
        }
        emit_progress(&mut on_progress, "downloading", 10, None, false, None);

        let dir = cache_dir(profile);
        let cached = read_verified_cache(&dir, MIGRATE_KEYS);

        let client = reqwest::blocking::Client::builder()
            .timeout(DOWNLOAD_TIMEOUT)
            .build()
            .map_err(|_| "request_failed")?;

        let mut latest: Option<SignedManifest> = None;
        let mut refused_integrity = false;
        for base in &releases {
            let from = format!("{base}/latest/download");
            let manifest_res = download_bounded(
                &client,
                &format!("{from}/{MIGRATOR_MANIFEST_FILENAME}"),
                MIGRATOR_MAX_MANIFEST_BYTES,
                cancel,
            );
            let sig_res = download_bounded(
                &client,
                &format!("{from}/{MIGRATOR_SIGNATURE_FILENAME}"),
                MAX_SIGNATURE_BYTES,
                cancel,
            );
            match (manifest_res, sig_res) {
                (Err("cancelled"), _) | (_, Err("cancelled")) => return Err("cancelled"),
                (Ok(m_bytes), Ok(s_bytes)) => {
                    match trust_manifest(m_bytes, s_bytes, MIGRATE_KEYS) {
                        Ok(signed) => {
                            latest = Some(signed);
                            break;
                        }
                        Err("untrusted_helper") => refused_integrity = true,
                        Err(_) => {}
                    }
                }
                _ => {}
            }
        }

        let latest = match latest {
            Some(s) => s,
            None => {
                if let Some(c) = cached.clone() {
                    c
                } else if refused_integrity {
                    return Err("untrusted_helper");
                } else {
                    return Err("network");
                }
            }
        };

        let (manifest, from_cache) = if let Some(ref c) = cached
            && compare_semver(&c.manifest.version, &latest.manifest.version)
                != std::cmp::Ordering::Less
        {
            emit_progress(
                &mut on_progress,
                "verifying",
                65,
                Some(&c.manifest),
                true,
                None,
            );
            (c.manifest.clone(), true)
        } else {
            emit_progress(
                &mut on_progress,
                "downloading",
                30,
                Some(&latest.manifest),
                false,
                None,
            );
            let mut bundle: Option<Vec<u8>> = None;
            let mut bundle_integrity_err = false;
            for base in &releases {
                let url = format!(
                    "{base}/download/v{}/{MIGRATOR_BUNDLE_FILENAME}",
                    latest.manifest.version
                );
                match download_bounded(&client, &url, MIGRATOR_MAX_BUNDLE_BYTES, cancel) {
                    Err("cancelled") => return Err("cancelled"),
                    Ok(bytes) => {
                        if matches_manifest(&bytes, &latest.manifest) {
                            bundle = Some(bytes);
                            break;
                        }
                        bundle_integrity_err = true;
                    }
                    Err(_) => {}
                }
            }
            let Some(bundle) = bundle else {
                return Err(if bundle_integrity_err {
                    "untrusted_helper"
                } else {
                    "network"
                });
            };
            if cancel.load(Ordering::Acquire) {
                return Err("cancelled");
            }
            write_cache_atomic(profile, &latest, &bundle)?;
            emit_progress(
                &mut on_progress,
                "verifying",
                70,
                Some(&latest.manifest),
                true,
                None,
            );
            (latest.manifest.clone(), false)
        };

        // Anti-TOCTOU re-verify right before spawn.
        if read_verified_cache(&dir, MIGRATE_KEYS).is_none() {
            let _ = clear_cache(profile);
            return Err("untrusted_helper");
        }

        emit_progress(
            &mut on_progress,
            "scanning",
            80,
            Some(&manifest),
            true,
            None,
        );

        let bundle_path = dir.join(MIGRATOR_BUNDLE_FILENAME);
        let raw_stdout = run_isolated_child(&bundle_path, &dir, source, source_dir, cancel)?;
        let parsed: Value = serde_json::from_str(&raw_stdout).map_err(|_| "request_failed")?;
        let validated = validate_migration_plan_v1(&parsed).map_err(|_| "request_failed")?;
        let sanitized = sanitize_migration_plan_secrets(validated);

        emit_progress(&mut on_progress, "done", 100, Some(&manifest), true, None);

        Ok(ScanOutput {
            plan: sanitized,
            manifest,
            from_cache,
        })
    })();

    match run {
        Ok(out) => Ok(out),
        Err("cancelled") => {
            emit_progress(&mut on_progress, "cancelled", 0, None, false, None);
            Err("cancelled")
        }
        Err(code) => {
            emit_progress(&mut on_progress, "error", 0, None, false, Some(code));
            Err(code)
        }
    }
}

pub fn now_iso_string() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    Timestamp::from_millisecond(ms)
        .map(|ts| format!("{ts:.3}"))
        .unwrap_or_else(|_| "1970-01-01T00:00:00.000Z".to_owned())
}
