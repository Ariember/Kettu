use super::*;
use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Mutex;

use base64::{Engine as _, engine::general_purpose::STANDARD as B64_STD};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::json;

use fs_ops::{JsonRead, hex_lower, read_json_file};
use manifest::{
    canonical_json, channel_manifest_signing_bytes, release_manifest_signing_bytes,
    resolve_binary_urls, resolve_manifest_urls, update_file_message, verify_channel_manifest,
    verify_release_manifest,
};

struct TestKeys {
    pair: Ed25519KeyPair,
    pub_b64: String,
}

impl TestKeys {
    fn generate() -> Self {
        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).expect("pkcs8");
        let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("keypair");
        let pub_b64 = B64_STD.encode(pair.public_key().as_ref());
        Self { pair, pub_b64 }
    }

    fn sign_release_manifest(&self, mut manifest: Value) -> Value {
        let bytes = release_manifest_signing_bytes(&manifest);
        let sig = B64_STD.encode(self.pair.sign(&bytes).as_ref());
        manifest
            .as_object_mut()
            .expect("object")
            .insert("signature".into(), Value::String(sig));
        manifest
    }

    fn sign_channel_manifest(&self, mut manifest: Value) -> Value {
        let bytes = channel_manifest_signing_bytes(&manifest);
        let sig = B64_STD.encode(self.pair.sign(&bytes).as_ref());
        manifest
            .as_object_mut()
            .expect("object")
            .insert("signature".into(), Value::String(sig));
        manifest
    }

    fn sign_binary(&self, binary_name: &str, bytes: &[u8]) -> String {
        let msg = update_file_message(binary_name, bytes);
        B64_STD.encode(self.pair.sign(&msg).as_ref())
    }
}

fn sha256_of(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex_lower(&hasher.finalize())
}

fn sample_bridge_entry(
    version: &str,
    platform: &str,
    arch: &str,
    bytes: &[u8],
    entry_sig: Option<String>,
) -> Value {
    let binary_name = protocol_bridge_binary_name(platform);
    let mut entry = json!({
        "id": PROTOCOL_BRIDGE_PLUGIN_ID,
        "name": "Protocol converter",
        "version": version,
        "publisher": "@kettu-labs",
        "official": true,
        "runtimeTier": 3,
        "category": "automation",
        "headless": true,
        "platforms": [platform],
        "arches": [arch],
        "binaryName": binary_name,
        "sizeBytes": bytes.len(),
        "sha256": sha256_of(bytes),
        "urls": {
            "mirror": format!("https://download.kettu.sh/download/v1.0.0/{binary_name}"),
            "github": format!("https://github.com/Ariember/Oinas/releases/download/v1.0.0/{binary_name}"),
        },
        "minProtocolVersion": 1,
        "maxProtocolVersion": 1,
    });
    if let Some(sig) = entry_sig {
        entry
            .as_object_mut()
            .unwrap()
            .insert("signature".into(), Value::String(sig));
    }
    entry
}

struct MockFetcher {
    manifests: HashMap<String, Result<String, FetchError>>,
    binaries: HashMap<String, Vec<u8>>,
    cancel_after_first_chunk: bool,
    calls: Mutex<Vec<String>>,
}

impl MockFetcher {
    fn new() -> Self {
        Self {
            manifests: HashMap::new(),
            binaries: HashMap::new(),
            cancel_after_first_chunk: false,
            calls: Mutex::new(Vec::new()),
        }
    }
}

impl BridgeFetcher for MockFetcher {
    fn fetch_manifest_text(
        &self,
        url: &str,
        _user_agent: &str,
        _max_bytes: usize,
        _route: &DownloadRoute,
        cancel: &AtomicBool,
    ) -> Result<String, FetchError> {
        self.calls.lock().unwrap().push(url.to_owned());
        if cancel.load(Ordering::Acquire) {
            return Err(FetchError::Cancelled);
        }
        match self.manifests.get(url) {
            Some(Ok(text)) => Ok(text.clone()),
            Some(Err(FetchError::Cancelled)) => Err(FetchError::Cancelled),
            Some(Err(FetchError::HttpStatus(code))) => Err(FetchError::HttpStatus(*code)),
            Some(Err(FetchError::TooLarge)) => Err(FetchError::TooLarge),
            Some(Err(FetchError::Io)) => Err(FetchError::Io),
            Some(Err(FetchError::Network)) | None => Err(FetchError::Network),
        }
    }

    fn download_to_file(
        &self,
        url: &str,
        _user_agent: &str,
        dest: &Path,
        expected_size_bytes: u64,
        _route: &DownloadRoute,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(u8),
    ) -> Result<(String, u64), FetchError> {
        self.calls.lock().unwrap().push(url.to_owned());
        if cancel.load(Ordering::Acquire) {
            return Err(FetchError::Cancelled);
        }
        let Some(bytes) = self.binaries.get(url) else {
            return Err(FetchError::HttpStatus(404));
        };
        if self.cancel_after_first_chunk {
            cancel.store(true, Ordering::Release);
        }
        let mut cursor = Cursor::new(bytes.as_slice());
        stream_reader_to_file(&mut cursor, dest, expected_size_bytes, cancel, on_progress)
    }
}

fn test_config(profile: &Path, keys: &TestKeys, cloud_enabled: bool) -> InstallConfig {
    InstallConfig {
        profile: profile.to_path_buf(),
        app_version: "1.0.0".to_owned(),
        pinned_bridge_version: "0.2.0".to_owned(),
        platform: "win32".to_owned(),
        arch: "x64".to_owned(),
        route: DownloadRoute {
            download_source: "auto".to_owned(),
            cloud_enabled,
            proxy_url: None,
            no_proxy: None,
        },
        keys: vec![keys.pub_b64.clone()],
    }
}

#[test]
fn canonical_json_sorts_nested_keys_deterministically() {
    let val = json!({
        "z": 1,
        "a": { "d": true, "b": [3, { "y": "hi", "x": null }] },
        "m": "ok"
    });
    assert_eq!(
        canonical_json(&val),
        r#"{"a":{"b":[3,{"x":null,"y":"hi"}],"d":true},"m":"ok","z":1}"#
    );
}

#[test]
fn release_and_channel_manifest_signatures_verify_and_reject_tampering() {
    let keys = TestKeys::generate();
    let other_keys = TestKeys::generate();
    let bytes = b"signed-protocol-bridge-binary";
    let entry = sample_bridge_entry("0.2.0", "win32", "x64", bytes, None);

    let unsigned_release = json!({
        "kettuVersion": "1.0.0",
        "releasedAt": "2026-12-01T00:00:00Z",
        "plugins": [entry.clone()],
    });
    let signed_release = keys.sign_release_manifest(unsigned_release);
    assert!(
        verify_release_manifest(&signed_release, &[keys.pub_b64.clone()], Some("1.0.0")).is_ok()
    );
    assert_eq!(
        verify_release_manifest(&signed_release, &[keys.pub_b64.clone()], Some("2.0.0")),
        Err(ManifestFailureKind::VersionMismatch)
    );
    assert_eq!(
        verify_release_manifest(
            &signed_release,
            &[other_keys.pub_b64.clone()],
            Some("1.0.0")
        ),
        Err(ManifestFailureKind::Untrusted)
    );

    let mut tampered = signed_release.clone();
    tampered["releasedAt"] = json!("2026-12-02T00:00:00Z");
    assert_eq!(
        verify_release_manifest(&tampered, &[keys.pub_b64.clone()], Some("1.0.0")),
        Err(ManifestFailureKind::Untrusted)
    );

    let unsigned_channel = json!({
        "schemaVersion": 2,
        "pluginId": PROTOCOL_BRIDGE_PLUGIN_ID,
        "releasedAt": "2026-12-01T00:00:00Z",
        "releases": [entry],
    });
    let signed_channel = keys.sign_channel_manifest(unsigned_channel);
    assert!(
        verify_channel_manifest(
            &signed_channel,
            &[keys.pub_b64.clone()],
            Some(PROTOCOL_BRIDGE_PLUGIN_ID)
        )
        .is_ok()
    );
    assert_eq!(
        verify_channel_manifest(
            &signed_channel,
            &[other_keys.pub_b64.clone()],
            Some(PROTOCOL_BRIDGE_PLUGIN_ID)
        ),
        Err(ManifestFailureKind::Untrusted)
    );
}

#[test]
fn route_resolution_respects_cloud_and_github_only_settings() {
    let github_only = DownloadRoute {
        download_source: "auto".to_owned(),
        cloud_enabled: false,
        proxy_url: None,
        no_proxy: None,
    };
    let urls = resolve_manifest_urls("1.2.3", &github_only);
    assert_eq!(urls.len(), 1);
    assert!(urls[0].url.starts_with(GITHUB_RELEASES_URL));

    let mirror_and_github = DownloadRoute {
        download_source: "auto".to_owned(),
        cloud_enabled: true,
        proxy_url: None,
        no_proxy: None,
    };
    let urls = resolve_manifest_urls("1.2.3", &mirror_and_github);
    assert_eq!(urls.len(), 2);
    assert!(urls[0].url.starts_with(DOWNLOADS_URL));
    assert!(urls[1].url.starts_with(GITHUB_RELEASES_URL));

    let entry = ManifestEntry {
        id: PROTOCOL_BRIDGE_PLUGIN_ID.to_owned(),
        name: "Protocol converter".to_owned(),
        version: "0.2.0".to_owned(),
        publisher: "@kettu-labs".to_owned(),
        official: true,
        category: "automation".to_owned(),
        headless: Some(true),
        platforms: vec!["win32".to_owned()],
        arches: Some(vec!["x64".to_owned()]),
        binary_name: "kettu-protocol-bridge.exe".to_owned(),
        size_bytes: 16,
        sha256: "a".repeat(64),
        urls: manifest::DownloadUrls {
            mirror: Some("https://download.kettu.sh/bin".to_owned()),
            github: Some("https://github.com/Ariember/Oinas/releases/download/v1/bin".to_owned()),
            direct: None,
        },
        min_protocol_version: 1,
        max_protocol_version: 1,
        min_kettu_version: None,
        signature: None,
    };
    let bin_github = resolve_binary_urls(&entry, &github_only);
    assert_eq!(bin_github.len(), 1);
    assert!(bin_github[0].url.contains("github.com"));

    let bin_both = resolve_binary_urls(&entry, &mirror_and_github);
    assert_eq!(bin_both.len(), 2);
    assert!(bin_both[0].url.contains("download.kettu.sh"));
}

#[test]
fn signed_install_verifies_persists_disabled_and_preserves_other_plugins() {
    let dir = tempfile::tempdir().unwrap();
    let keys = TestKeys::generate();
    let config = test_config(dir.path(), &keys, false);

    // Seed an existing unrelated plugin in registry.json to ensure preservation.
    let base_dir = dir.path().join(NATIVE_PLUGINS_DIR);
    fs::create_dir_all(&base_dir).unwrap();
    fs::write(
        base_dir.join(REGISTRY_FILE),
        serde_json::to_string_pretty(&json!({
            "version": 1,
            "plugins": {
                "sh.kettu.remote-desktop": {
                    "installed": true,
                    "enabled": false,
                    "version": "1.0.0"
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let binary_bytes = b"real-signed-kettu-protocol-bridge-binary-v0.2.0".to_vec();
    let entry_sig = keys.sign_binary("kettu-protocol-bridge.exe", &binary_bytes);
    let entry = sample_bridge_entry("0.2.0", "win32", "x64", &binary_bytes, Some(entry_sig));
    let manifest = keys.sign_release_manifest(json!({
        "kettuVersion": "1.0.0",
        "releasedAt": "2026-12-01T00:00:00Z",
        "plugins": [entry],
    }));

    let manifest_url = resolve_manifest_urls("1.0.0", &config.route)[0].url.clone();
    let binary_url =
        "https://github.com/Ariember/Oinas/releases/download/v1.0.0/kettu-protocol-bridge.exe"
            .to_owned();

    let mut fetcher = MockFetcher::new();
    fetcher
        .manifests
        .insert(manifest_url, Ok(manifest.to_string()));
    fetcher.binaries.insert(binary_url, binary_bytes.clone());

    assert_eq!(inspect_installed_bridge(&config), DiskInspection::Missing);

    let cancel = AtomicBool::new(false);
    let commit_lock = Mutex::new(());
    let mut progress_seen = Vec::new();
    let installed = install_protocol_bridge(&config, &fetcher, &cancel, &commit_lock, &mut |pct| {
        progress_seen.push(pct)
    })
    .expect("signed install should succeed");

    assert_eq!(installed.version, "0.2.0");
    assert_eq!(installed.binary_name, "kettu-protocol-bridge.exe");
    assert_eq!(installed.size_bytes, binary_bytes.len() as u64);
    assert_eq!(installed.sha256, sha256_of(&binary_bytes));
    assert!(progress_seen.contains(&0));
    assert_eq!(progress_seen.last(), Some(&100));

    // Shared registry preserves remote-desktop and persists enabled=false for protocol-bridge.
    let JsonRead::Ok(reg) = read_json_file(&base_dir.join(REGISTRY_FILE)) else {
        panic!("registry should be readable");
    };
    assert_eq!(reg["plugins"]["sh.kettu.remote-desktop"]["installed"], true);
    assert_eq!(reg["plugins"][PROTOCOL_BRIDGE_PLUGIN_ID]["installed"], true);
    assert_eq!(reg["plugins"][PROTOCOL_BRIDGE_PLUGIN_ID]["enabled"], false);

    // Subsequent read-only disk inspection succeeds without network.
    assert_eq!(
        inspect_installed_bridge(&config),
        DiskInspection::Ok(installed.clone())
    );

    // Tampering with binary bytes on disk (same byte length) is detected via SHA-256.
    fs::write(
        &installed.binary_path,
        b"corrupted-binary-payload-same-len-0000000000000",
    )
    .unwrap();
    assert_eq!(
        inspect_installed_bridge(&config),
        DiskInspection::Corrupt(BridgeReason::VerificationFailed)
    );
}

#[test]
fn forged_manifest_and_tampered_download_fail_closed() {
    let dir = tempfile::tempdir().unwrap();
    let trusted = TestKeys::generate();
    let attacker = TestKeys::generate();
    let config = test_config(dir.path(), &trusted, false);

    let binary_bytes = b"payload-v0.2.0".to_vec();
    let entry = sample_bridge_entry("0.2.0", "win32", "x64", &binary_bytes, None);
    let forged_manifest = attacker.sign_release_manifest(json!({
        "kettuVersion": "1.0.0",
        "releasedAt": "2026-12-01T00:00:00Z",
        "plugins": [entry.clone()],
    }));

    let manifest_url = resolve_manifest_urls("1.0.0", &config.route)[0].url.clone();
    let binary_url =
        "https://github.com/Ariember/Oinas/releases/download/v1.0.0/kettu-protocol-bridge.exe"
            .to_owned();

    let mut forged_fetcher = MockFetcher::new();
    forged_fetcher
        .manifests
        .insert(manifest_url.clone(), Ok(forged_manifest.to_string()));
    forged_fetcher
        .binaries
        .insert(binary_url.clone(), binary_bytes.clone());

    let cancel = AtomicBool::new(false);
    let commit_lock = Mutex::new(());
    let err = install_protocol_bridge(&config, &forged_fetcher, &cancel, &commit_lock, &mut |_| {})
        .unwrap_err();
    assert_eq!(err, InstallError::Failed(BridgeReason::SignatureInvalid));
    assert_eq!(inspect_installed_bridge(&config), DiskInspection::Missing);

    // Valid manifest, but downloaded binary digest mismatches pinned SHA-256.
    let valid_manifest = trusted.sign_release_manifest(json!({
        "kettuVersion": "1.0.0",
        "releasedAt": "2026-12-01T00:00:00Z",
        "plugins": [entry],
    }));
    let mut tampered_fetcher = MockFetcher::new();
    tampered_fetcher
        .manifests
        .insert(manifest_url, Ok(valid_manifest.to_string()));
    tampered_fetcher
        .binaries
        .insert(binary_url, b"tampered-bytes".to_vec());

    let err = install_protocol_bridge(
        &config,
        &tampered_fetcher,
        &cancel,
        &commit_lock,
        &mut |_| {},
    )
    .unwrap_err();
    assert_eq!(err, InstallError::Failed(BridgeReason::VerificationFailed));
    assert_eq!(inspect_installed_bridge(&config), DiskInspection::Missing);
}

#[test]
fn cancellation_aborts_download_without_committing_files() {
    let dir = tempfile::tempdir().unwrap();
    let keys = TestKeys::generate();
    let config = test_config(dir.path(), &keys, false);

    let binary_bytes = b"protocol-bridge-cancel-test-payload".to_vec();
    let entry = sample_bridge_entry("0.2.0", "win32", "x64", &binary_bytes, None);
    let manifest = keys.sign_release_manifest(json!({
        "kettuVersion": "1.0.0",
        "releasedAt": "2026-12-01T00:00:00Z",
        "plugins": [entry],
    }));

    let manifest_url = resolve_manifest_urls("1.0.0", &config.route)[0].url.clone();
    let binary_url =
        "https://github.com/Ariember/Oinas/releases/download/v1.0.0/kettu-protocol-bridge.exe"
            .to_owned();

    let mut fetcher = MockFetcher::new();
    fetcher.cancel_after_first_chunk = true;
    fetcher
        .manifests
        .insert(manifest_url, Ok(manifest.to_string()));
    fetcher.binaries.insert(binary_url, binary_bytes);

    let cancel = AtomicBool::new(false);
    let commit_lock = Mutex::new(());
    let err =
        install_protocol_bridge(&config, &fetcher, &cancel, &commit_lock, &mut |_| {}).unwrap_err();
    assert_eq!(err, InstallError::Cancelled);
    assert_eq!(inspect_installed_bridge(&config), DiskInspection::Missing);
    assert!(
        !dir.path()
            .join(NATIVE_PLUGINS_DIR)
            .join(REGISTRY_FILE)
            .exists()
    );
}

#[test]
fn recall_list_blocks_installation_with_signature_invalid() {
    let dir = tempfile::tempdir().unwrap();
    let keys = TestKeys::generate();
    let config = test_config(dir.path(), &keys, false);

    let state_dir = dir.path().join("state");
    fs::create_dir_all(&state_dir).unwrap();
    fs::write(
        state_dir.join("plugin-recalls.json"),
        json!({
            "version": 1,
            "etag": "v1",
            "list": {
                "version": 1,
                "updatedAt": 1000,
                "recalls": [{
                    "id": "recall-bridge-0.2.0",
                    "listingId": PROTOCOL_BRIDGE_PLUGIN_ID,
                    "versions": "<=0.2.0",
                    "reason": { "en": "Recalled", "zh-CN": "Recalled" },
                    "recalledAt": 1000
                }]
            }
        })
        .to_string(),
    )
    .unwrap();

    let fetcher = MockFetcher::new();
    let cancel = AtomicBool::new(false);
    let commit_lock = Mutex::new(());
    let err =
        install_protocol_bridge(&config, &fetcher, &cancel, &commit_lock, &mut |_| {}).unwrap_err();
    assert_eq!(err, InstallError::Failed(BridgeReason::SignatureInvalid));
    assert!(fetcher.calls.lock().unwrap().is_empty());
}

#[test]
fn default_pinned_version_and_release_keys_load_from_repo_manifests() {
    assert!(!pinned_bridge_version().is_empty());
    assert!(manifest::is_safe_version_segment(pinned_bridge_version()));
    let keys = default_release_keys();
    assert_eq!(keys.len(), 2);
    for key in keys {
        let raw = B64_STD.decode(key).expect("valid base64 key");
        assert_eq!(raw.len(), 32);
    }
}
