use std::fs;
use std::io::Cursor;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::Sharing;
use super::fs_safe::hex_lower;
use super::helper::{
    DataLaneAttachment, HelperBridge, HelperError, HelperFailureReason, HelperPermissions,
    HelperRunState, HelperState, ViewerSummary, sanitized_native_env,
};
use super::install::{
    FetchError, FetchResponse, Fetcher, NATIVE_PLUGINS_DIR, REGISTRY_FILE,
    SIGNED_MANIFEST_CACHE_FILE,
};
use super::manifest::{
    REMOTE_DESKTOP_IPC_PROTOCOL_VERSION, REMOTE_DESKTOP_PLUGIN_ID, canonical_json,
    channel_manifest_signing_bytes, release_manifest_signing_bytes, resolve_binary_urls,
    resolve_channel_manifest_urls, verify_entry_binary_signature,
};
use super::parse::{
    CONFLICT, DownloadRoute, DownloadSource, INVALID_REQUEST, INVALID_SESSION_ID,
    OPERATION_RESTRICTED, ParsedRequest, SharingMode, UNEXPECTED_FIELD, parse_request,
};

fn generate_ed25519() -> (Ed25519KeyPair, String) {
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).expect("pkcs8");
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("keypair");
    let pub_b64 = STANDARD.encode(pair.public_key().as_ref());
    (pair, pub_b64)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    hex_lower(&h.finalize())
}

fn sign_entry_binary(pair: &Ed25519KeyPair, binary_name: &str, bytes: &[u8]) -> String {
    let mut msg = Vec::with_capacity(binary_name.len() + 1 + bytes.len());
    msg.extend_from_slice(binary_name.as_bytes());
    msg.push(b'\n');
    msg.extend_from_slice(bytes);
    STANDARD.encode(pair.sign(&msg).as_ref())
}

fn make_rd_entry(
    version: &str,
    platform: &str,
    arch: &str,
    bytes: &[u8],
    official: bool,
    min_proto: u32,
    max_proto: u32,
    min_kettu: Option<&str>,
    entry_signer: Option<&Ed25519KeyPair>,
) -> Value {
    let binary_name = if platform == "win32" {
        "kettu-remote-desktop.exe"
    } else {
        "kettu-remote-desktop"
    };
    let mut obj = json!({
        "id": REMOTE_DESKTOP_PLUGIN_ID,
        "name": "Remote Desktop",
        "version": version,
        "publisher": "@kettu-labs",
        "official": official,
        "runtimeTier": 3,
        "category": "desktop",
        "headless": false,
        "streamBus": true,
        "permissions": ["remote.hosts", "remote.stream", "desktop.control"],
        "platforms": [platform],
        "arches": [arch],
        "binaryName": binary_name,
        "sizeBytes": bytes.len(),
        "sha256": sha256_hex(bytes),
        "urls": {
            "mirror": format!("https://download.kettu.sh/native-plugins/rd/v{version}/{binary_name}"),
            "github": format!("https://github.com/KettuAI/plugins/releases/download/rd-v{version}/{binary_name}"),
        },
        "minProtocolVersion": min_proto,
        "maxProtocolVersion": max_proto,
    });
    if let Some(min_k) = min_kettu {
        obj["minKettuVersion"] = json!(min_k);
    }
    if let Some(signer) = entry_signer {
        obj["signature"] = json!(sign_entry_binary(signer, binary_name, bytes));
    }
    obj
}

fn sign_channel_manifest(pair: &Ed25519KeyPair, releases: Vec<Value>) -> Value {
    let mut unsigned = json!({
        "schemaVersion": 2,
        "pluginId": REMOTE_DESKTOP_PLUGIN_ID,
        "releasedAt": "2026-01-01T00:00:00Z",
        "releases": releases,
    });
    let sig = STANDARD.encode(
        pair.sign(&channel_manifest_signing_bytes(&unsigned))
            .as_ref(),
    );
    unsigned["signature"] = json!(sig);
    unsigned
}

fn sign_release_manifest(pair: &Ed25519KeyPair, kettu_version: &str, plugins: Vec<Value>) -> Value {
    let mut unsigned = json!({
        "kettuVersion": kettu_version,
        "releasedAt": "2026-01-01T00:00:00Z",
        "plugins": plugins,
    });
    let sig = STANDARD.encode(
        pair.sign(&release_manifest_signing_bytes(&unsigned))
            .as_ref(),
    );
    unsigned["signature"] = json!(sig);
    unsigned
}

struct ClosureFetcher {
    calls: Arc<AtomicUsize>,
    urls: Arc<Mutex<Vec<String>>>,
    handler: Box<dyn Fn(&str) -> Result<(u16, Vec<u8>), FetchError> + Send + Sync>,
}

impl Fetcher for ClosureFetcher {
    fn get(
        &self,
        url: &str,
        _user_agent: &str,
        _accept: Option<&str>,
        cancel: &AtomicBool,
    ) -> Result<FetchResponse, FetchError> {
        if cancel.load(Ordering::Acquire) {
            return Err(FetchError::Aborted);
        }
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.urls.lock().unwrap().push(url.to_owned());
        let (status, body) = (self.handler)(url)?;
        Ok(FetchResponse {
            status,
            body: Box::new(Cursor::new(body)),
        })
    }
}

#[derive(Clone)]
struct MockHelperControl {
    state: Arc<Mutex<HelperState>>,
    run_state: Arc<Mutex<HelperRunState>>,
    start_count: Arc<AtomicUsize>,
    stop_count: Arc<AtomicUsize>,
    disconnect_count: Arc<AtomicUsize>,
    start_error: Arc<Mutex<Option<HelperError>>>,
}

impl MockHelperControl {
    fn new(version: &str, screen_recording: bool, accessibility: bool) -> Self {
        Self {
            state: Arc::new(Mutex::new(HelperState {
                version: Some(version.to_owned()),
                hardware_encoder: false,
                permissions: HelperPermissions {
                    screen_recording,
                    accessibility,
                },
            })),
            run_state: Arc::new(Mutex::new(HelperRunState::Off)),
            start_count: Arc::new(AtomicUsize::new(0)),
            stop_count: Arc::new(AtomicUsize::new(0)),
            disconnect_count: Arc::new(AtomicUsize::new(0)),
            start_error: Arc::new(Mutex::new(None)),
        }
    }

    fn bridge(&self) -> Box<dyn HelperBridge> {
        Box::new(MockHelperBridge(self.clone()))
    }
}

struct MockHelperBridge(MockHelperControl);

impl HelperBridge for MockHelperBridge {
    fn run_state(&self) -> HelperRunState {
        *self.0.run_state.lock().unwrap()
    }

    fn state(&self) -> HelperState {
        self.0.state.lock().unwrap().clone()
    }

    fn poll_state(&mut self) {}

    fn ensure_started(&mut self, _binary_path: &Path) -> Result<HelperState, HelperError> {
        self.0.start_count.fetch_add(1, Ordering::SeqCst);
        if let Some(err) = *self.0.start_error.lock().unwrap() {
            return Err(err);
        }
        *self.0.run_state.lock().unwrap() = HelperRunState::Running;
        Ok(self.state())
    }

    fn probe(&mut self) -> Result<HelperState, HelperError> {
        Ok(self.state())
    }

    fn disconnect_all(&mut self) {
        self.0.disconnect_count.fetch_add(1, Ordering::SeqCst);
    }

    fn stop(&mut self) {
        self.0.stop_count.fetch_add(1, Ordering::SeqCst);
        *self.0.run_state.lock().unwrap() = HelperRunState::Off;
    }
}

#[derive(Clone, Default)]
struct MockDataLaneControl {
    registered: Arc<AtomicBool>,
    revoke_count: Arc<AtomicUsize>,
    disconnect_count: Arc<AtomicUsize>,
    viewers: Arc<Mutex<ViewerSummary>>,
}

impl MockDataLaneControl {
    fn attachment(&self) -> Box<dyn DataLaneAttachment> {
        Box::new(MockDataLane(self.clone()))
    }
}

struct MockDataLane(MockDataLaneControl);

impl DataLaneAttachment for MockDataLane {
    fn register(&mut self) -> Result<(), &'static str> {
        self.0.registered.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn revoke(&mut self) {
        if self.0.registered.swap(false, Ordering::SeqCst) {
            self.0.revoke_count.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn disconnect_all_viewers(&mut self) -> Result<(), &'static str> {
        self.0.disconnect_count.fetch_add(1, Ordering::SeqCst);
        *self.0.viewers.lock().unwrap() = ViewerSummary::default();
        Ok(())
    }

    fn viewers(&self) -> ViewerSummary {
        self.0.viewers.lock().unwrap().clone()
    }
}

fn build_test_sharing(
    platform: &str,
    arch: &str,
    app_version: &str,
    keys: Vec<String>,
    fetcher: Arc<dyn Fetcher>,
    helper: Box<dyn HelperBridge>,
    data_lane: Option<Box<dyn DataLaneAttachment>>,
) -> Sharing {
    let mut s = Sharing::default();
    s.platform = platform.to_owned();
    s.arch = arch.to_owned();
    s.app_version = app_version.to_owned();
    s.supported = super::parse::is_remote_desktop_platform_supported(platform, arch);
    s.host_protocol_version = Some(REMOTE_DESKTOP_IPC_PROTOCOL_VERSION);
    s.keys = keys;
    s.fetcher = fetcher;
    s.helper = helper;
    s.data_lane = data_lane;
    s
}

fn noop_fetcher() -> (Arc<ClosureFetcher>, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let urls = Arc::new(Mutex::new(Vec::new()));
    let f = Arc::new(ClosureFetcher {
        calls: calls.clone(),
        urls,
        handler: Box::new(|_| Err(FetchError::Network)),
    });
    (f, calls)
}

#[test]
fn cancelled_install_ignores_late_progress_and_worker_exit() {
    let dir = tempfile::tempdir().unwrap();
    let (fetcher, calls) = noop_fetcher();
    let mut sharing = build_test_sharing(
        "win32",
        "x64",
        "1.0.0",
        vec![],
        fetcher,
        MockHelperControl::new("1.0.0", true, true).bridge(),
        None,
    );
    let initial = sharing
        .service(
            dir.path(),
            &json!({}),
            0,
            false,
            &json!({"action":"status"}),
            &mut |_| {},
        )
        .unwrap();
    let mut pushes = vec![];
    let super::Dispatch::Install(task) = sharing
        .dispatch(
            dir.path(),
            &json!({}),
            0,
            false,
            &json!({"action":"install","confirmed":true,"revision":initial["revision"]}),
            &mut |v| pushes.push(v),
        )
        .unwrap()
    else {
        panic!("expected a download")
    };
    assert_eq!(pushes[0]["state"], "installing");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let generation = task.generation();
    sharing.install_progress(generation, 42, &mut |v| pushes.push(v));
    assert_eq!(pushes[1]["progress"], 42);
    let stopped = sharing
        .service(
            dir.path(),
            &json!({}),
            0,
            false,
            &json!({"action":"stop"}),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(stopped["state"], "off");
    assert!(task.cancel.load(Ordering::Acquire));
    sharing.install_progress(generation, 67, &mut |v| pushes.push(v));
    assert_eq!(pushes.len(), 2);
    assert_eq!(sharing.finish_install(generation, None).unwrap(), stopped);
}

#[test]
fn parse_request_enforces_strict_keys_confirmation_and_positive_revisions() {
    assert_eq!(
        parse_request(&json!({"action": "status"})),
        Ok(ParsedRequest::Status)
    );
    assert_eq!(
        parse_request(&json!({"action": "stop"})),
        Ok(ParsedRequest::Stop)
    );
    assert_eq!(
        parse_request(&json!({"action": "disconnectAll"})),
        Ok(ParsedRequest::DisconnectAll)
    );
    assert_eq!(
        parse_request(&json!({"action": "install", "confirmed": true, "revision": 3})),
        Ok(ParsedRequest::Install { revision: 3 })
    );
    assert_eq!(
        parse_request(&json!({"action": "start", "confirmed": true, "revision": 4})),
        Ok(ParsedRequest::Start { revision: 4 })
    );

    for bad in [
        json!(null),
        json!({}),
        json!({"action": "unknown"}),
        json!({"action": "install", "revision": 1}),
        json!({"action": "install", "confirmed": false, "revision": 1}),
        json!({"action": "install", "confirmed": true, "revision": 0}),
        json!({"action": "start", "confirmed": true, "revision": -2}),
        json!({"action": "start", "confirmed": true, "revision": 1.5}),
    ] {
        assert_eq!(parse_request(&bad), Err(INVALID_REQUEST));
    }

    for extra in [
        json!({"action": "status", "extra": 1}),
        json!({"action": "disconnectAll", "confirmed": true}),
        json!({"action": "stop", "reason": "user"}),
        json!({"action": "start", "confirmed": true, "revision": 1, "extra": true}),
    ] {
        assert_eq!(parse_request(&extra), Err(UNEXPECTED_FIELD));
    }
}

#[test]
fn zero_constructor_io_read_only_status_and_unsupported_platform() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path();
    let (fetcher, fetch_calls) = noop_fetcher();
    let helper_ctrl = MockHelperControl::new("1.0.0", true, true);
    let (_pair, pub_key) = generate_ed25519();

    let mut sharing = build_test_sharing(
        "darwin",
        "arm64",
        "1.0.0",
        vec![pub_key],
        fetcher,
        helper_ctrl.bridge(),
        None,
    );
    assert!(!profile.join(NATIVE_PLUGINS_DIR).exists());

    let mut emitted = Vec::new();
    let snap = sharing
        .service(
            profile,
            &json!({}),
            0,
            false,
            &json!({"action": "status"}),
            &mut |v| emitted.push(v),
        )
        .unwrap();

    assert_eq!(snap["revision"], 1);
    assert_eq!(snap["supported"], true);
    assert_eq!(snap["listening"], false);
    assert_eq!(snap["installed"], false);
    assert_eq!(snap["enabled"], false);
    assert_eq!(snap["permissionsReady"], false);
    assert_eq!(snap["viewerCount"], 0);
    assert_eq!(snap["state"], "off");
    assert!(snap.get("reason").is_none());
    assert!(snap.get("progress").is_none());
    assert!(snap.get("controller").is_none());
    assert!(snap.get("mode").is_none());
    assert_eq!(fetch_calls.load(Ordering::SeqCst), 0);
    assert_eq!(helper_ctrl.start_count.load(Ordering::SeqCst), 0);
    assert!(!profile.join(NATIVE_PLUGINS_DIR).exists());

    assert_eq!(
        sharing.service(
            profile,
            &json!({}),
            1,
            false,
            &json!({"action": "status"}),
            &mut |_| {},
        ),
        Err(INVALID_SESSION_ID)
    );
    assert_eq!(
        sharing.service(
            profile,
            &json!({}),
            0,
            false,
            &json!({"action": "start", "confirmed": true, "revision": 999}),
            &mut |_| {},
        ),
        Err(CONFLICT)
    );

    // Unsupported platform (Linux).
    let (linux_fetcher, _) = noop_fetcher();
    let mut linux = build_test_sharing(
        "linux",
        "x64",
        "1.0.0",
        vec![],
        linux_fetcher,
        MockHelperControl::new("1.0.0", false, false).bridge(),
        None,
    );
    let l_snap = linux
        .service(
            profile,
            &json!({}),
            0,
            false,
            &json!({"action": "status"}),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(l_snap["supported"], false);
    assert_eq!(l_snap["state"], "off");
    assert_eq!(l_snap["reason"], "unsupported");

    // A change in the listening router invalidates the earlier confirmation.
    assert_eq!(
        linux.service(
            profile,
            &json!({}),
            0,
            true,
            &json!({"action":"start","confirmed":true,"revision":l_snap["revision"]}),
            &mut |_| {}
        ),
        Err(CONFLICT)
    );
    let l_snap = linux
        .service(
            profile,
            &json!({}),
            0,
            true,
            &json!({"action":"status"}),
            &mut |_| {},
        )
        .unwrap();
    let l_start = linux
        .service(
            profile,
            &json!({}),
            0,
            true,
            &json!({"action": "start", "confirmed": true, "revision": l_snap["revision"]}),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(l_start["state"], "failed");
    assert_eq!(l_start["reason"], "unsupported");
}

#[test]
fn signed_install_verifies_ed25519_sha256_caches_manifest_and_never_auto_enables() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path();
    let (good_pair, trusted_key) = generate_ed25519();
    let (wrong_pair, _) = generate_ed25519();
    let valid_bytes = b"official-signed-remote-desktop-binary-payload-v1.0.0".to_vec();

    let mode = Arc::new(Mutex::new("untrusted".to_owned()));
    let good_manifest = sign_channel_manifest(
        &good_pair,
        vec![make_rd_entry(
            "1.0.0",
            "darwin",
            "arm64",
            &valid_bytes,
            true,
            REMOTE_DESKTOP_IPC_PROTOCOL_VERSION,
            REMOTE_DESKTOP_IPC_PROTOCOL_VERSION,
            None,
            Some(&good_pair),
        )],
    );
    let wrong_sig_manifest = sign_channel_manifest(
        &wrong_pair,
        vec![make_rd_entry(
            "1.0.0",
            "darwin",
            "arm64",
            &valid_bytes,
            true,
            REMOTE_DESKTOP_IPC_PROTOCOL_VERSION,
            REMOTE_DESKTOP_IPC_PROTOCOL_VERSION,
            None,
            None,
        )],
    );
    let non_official_manifest = sign_channel_manifest(
        &good_pair,
        vec![make_rd_entry(
            "1.0.0",
            "darwin",
            "arm64",
            &valid_bytes,
            false,
            REMOTE_DESKTOP_IPC_PROTOCOL_VERSION,
            REMOTE_DESKTOP_IPC_PROTOCOL_VERSION,
            None,
            None,
        )],
    );
    let bad_proto_manifest = sign_channel_manifest(
        &good_pair,
        vec![make_rd_entry(
            "2.0.0",
            "darwin",
            "arm64",
            &valid_bytes,
            true,
            99,
            99,
            None,
            None,
        )],
    );

    let mode_clone = mode.clone();
    let bytes_clone = valid_bytes.clone();
    let fetcher = Arc::new(ClosureFetcher {
        calls: Arc::new(AtomicUsize::new(0)),
        urls: Arc::new(Mutex::new(Vec::new())),
        handler: Box::new(move |url| {
            let current = mode_clone.lock().unwrap().clone();
            if current == "offline" {
                return Err(FetchError::Network);
            }
            if url.ends_with("manifest.json") {
                let doc = match current.as_str() {
                    "untrusted" => &wrong_sig_manifest,
                    "non-official" => &non_official_manifest,
                    "version-mismatch" => &bad_proto_manifest,
                    _ => &good_manifest,
                };
                return Ok((200, serde_json::to_vec(doc).unwrap()));
            }
            if current == "bad-sha" {
                return Ok((200, b"TAMPERED_BINARY_BYTES_DIFFERENT_DIGEST".to_vec()));
            }
            Ok((200, bytes_clone.clone()))
        }),
    });

    let helper_ctrl = MockHelperControl::new("1.0.0", true, true);
    let mut sharing = build_test_sharing(
        "darwin",
        "arm64",
        "1.0.0",
        vec![trusted_key.clone()],
        fetcher,
        helper_ctrl.bridge(),
        None,
    );

    let mut snap = sharing
        .service(
            profile,
            &json!({}),
            0,
            false,
            &json!({"action": "status"}),
            &mut |_| {},
        )
        .unwrap();

    for (test_mode, expected_reason) in [
        ("untrusted", "signature_invalid"),
        ("non-official", "signature_invalid"),
        ("version-mismatch", "version_mismatch"),
        ("offline", "offline"),
        ("bad-sha", "verification_failed"),
    ] {
        *mode.lock().unwrap() = test_mode.to_owned();
        snap = sharing
            .service(
                profile,
                &json!({}),
                0,
                false,
                &json!({"action": "install", "confirmed": true, "revision": snap["revision"]}),
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(snap["state"], "failed", "mode={test_mode}");
        assert_eq!(snap["reason"], expected_reason, "mode={test_mode}");
        assert_eq!(snap["installed"], false, "mode={test_mode}");
        assert_eq!(snap["enabled"], false, "mode={test_mode}");
    }

    // Valid signed install.
    *mode.lock().unwrap() = "valid".to_owned();
    let mut emitted = Vec::new();
    snap = sharing
        .service(
            profile,
            &json!({}),
            0,
            false,
            &json!({"action": "install", "confirmed": true, "revision": snap["revision"]}),
            &mut |v| emitted.push(v),
        )
        .unwrap();
    assert_eq!(snap["state"], "off");
    assert_eq!(snap["installed"], true);
    assert_eq!(snap["enabled"], false);
    assert!(snap.get("reason").is_none());
    assert!(snap.get("progress").is_none());
    assert_eq!(helper_ctrl.start_count.load(Ordering::SeqCst), 0);
    assert!(emitted.iter().any(|e| e["state"] == "installing"));

    let cached_manifest = profile
        .join(NATIVE_PLUGINS_DIR)
        .join(REMOTE_DESKTOP_PLUGIN_ID)
        .join(SIGNED_MANIFEST_CACHE_FILE);
    assert!(cached_manifest.is_file());

    let reg: Value = serde_json::from_slice(
        &fs::read(profile.join(NATIVE_PLUGINS_DIR).join(REGISTRY_FILE)).unwrap(),
    )
    .unwrap();
    assert_eq!(reg["plugins"][REMOTE_DESKTOP_PLUGIN_ID]["enabled"], false);
    assert_eq!(reg["plugins"][REMOTE_DESKTOP_PLUGIN_ID]["installed"], true);

    // Cold offline restart re-verifies cached signed manifest + entry signature with zero network.
    let (offline_fetcher, offline_calls) = noop_fetcher();
    let mut cold = build_test_sharing(
        "darwin",
        "arm64",
        "1.0.0",
        vec![trusted_key.clone()],
        offline_fetcher,
        MockHelperControl::new("1.0.0", true, true).bridge(),
        None,
    );
    let cold_snap = cold
        .service(
            profile,
            &json!({}),
            0,
            false,
            &json!({"action": "status"}),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(cold_snap["installed"], true);
    assert_eq!(cold_snap["enabled"], false);
    assert_eq!(cold_snap["state"], "off");
    assert_eq!(offline_calls.load(Ordering::SeqCst), 0);

    // Host protocol bump rejects old cached manifest with version_mismatch.
    let (bumped_fetcher, _) = noop_fetcher();
    let mut bumped = build_test_sharing(
        "darwin",
        "arm64",
        "1.0.0",
        vec![trusted_key],
        bumped_fetcher,
        MockHelperControl::new("1.0.0", true, true).bridge(),
        None,
    );
    bumped.host_protocol_version = Some(REMOTE_DESKTOP_IPC_PROTOCOL_VERSION + 1);
    let bumped_snap = bumped
        .service(
            profile,
            &json!({}),
            0,
            false,
            &json!({"action": "status"}),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(bumped_snap["installed"], false);
    assert_eq!(bumped_snap["reason"], "version_mismatch");
}

#[test]
fn registry_only_hijack_and_forged_manifest_are_rejected_and_reinstall_scrubs_enabled() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path();
    let (good_pair, trusted_key) = generate_ed25519();
    let (wrong_pair, _) = generate_ed25519();
    let rogue_bytes = b"untrusted-local-binary-dropped-on-disk";
    let official_bytes = b"official-reinstalled-binary-v1.0.0";

    let base_dir = profile.join(NATIVE_PLUGINS_DIR);
    let plugin_dir = base_dir.join(REMOTE_DESKTOP_PLUGIN_ID);
    let ver_dir = plugin_dir.join("1.0.0");
    fs::create_dir_all(&ver_dir).unwrap();
    fs::write(ver_dir.join("kettu-remote-desktop"), rogue_bytes).unwrap();
    fs::write(
        base_dir.join(REGISTRY_FILE),
        serde_json::to_vec_pretty(&json!({
            "version": 1,
            "plugins": {
                "sh.kettu.other-plugin": { "installed": true, "enabled": true },
                "sh.kettu.remote-desktop": {
                    "installed": true,
                    "enabled": true,
                    "version": "1.0.0",
                    "binaryName": "kettu-remote-desktop",
                    "sha256": sha256_hex(rogue_bytes),
                    "sizeBytes": rogue_bytes.len(),
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let official_manifest = sign_channel_manifest(
        &good_pair,
        vec![make_rd_entry(
            "1.0.0",
            "darwin",
            "arm64",
            official_bytes,
            true,
            REMOTE_DESKTOP_IPC_PROTOCOL_VERSION,
            REMOTE_DESKTOP_IPC_PROTOCOL_VERSION,
            None,
            None,
        )],
    );
    let fetcher = Arc::new(ClosureFetcher {
        calls: Arc::new(AtomicUsize::new(0)),
        urls: Arc::new(Mutex::new(Vec::new())),
        handler: Box::new(move |url| {
            if url.ends_with("manifest.json") {
                Ok((200, serde_json::to_vec(&official_manifest).unwrap()))
            } else {
                Ok((200, official_bytes.to_vec()))
            }
        }),
    });

    let mut sharing = build_test_sharing(
        "darwin",
        "arm64",
        "1.0.0",
        vec![trusted_key],
        fetcher,
        MockHelperControl::new("1.0.0", true, true).bridge(),
        None,
    );

    // Registry-only without signed manifest -> signature_invalid, never hijacks enabled.
    let s1 = sharing
        .service(
            profile,
            &json!({}),
            0,
            true,
            &json!({"action": "status"}),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(s1["installed"], false);
    assert_eq!(s1["enabled"], false);
    assert_eq!(s1["reason"], "signature_invalid");

    let start_blocked = sharing
        .service(
            profile,
            &json!({}),
            0,
            true,
            &json!({"action": "start", "confirmed": true, "revision": s1["revision"]}),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(start_blocked["state"], "failed");
    assert_eq!(start_blocked["reason"], "signature_invalid");

    // Forged cached manifest -> signature_invalid.
    let forged = sign_channel_manifest(
        &wrong_pair,
        vec![make_rd_entry(
            "1.0.0",
            "darwin",
            "arm64",
            rogue_bytes,
            true,
            REMOTE_DESKTOP_IPC_PROTOCOL_VERSION,
            REMOTE_DESKTOP_IPC_PROTOCOL_VERSION,
            None,
            None,
        )],
    );
    fs::write(
        plugin_dir.join(SIGNED_MANIFEST_CACHE_FILE),
        serde_json::to_vec(&forged).unwrap(),
    )
    .unwrap();
    let s2 = sharing
        .service(
            profile,
            &json!({}),
            0,
            true,
            &json!({"action": "status"}),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(s2["installed"], false);
    assert_eq!(s2["reason"], "signature_invalid");

    // Authentic manifest with minKettuVersion > appVersion -> version_mismatch.
    let future_min = sign_channel_manifest(
        &good_pair,
        vec![make_rd_entry(
            "1.0.0",
            "darwin",
            "arm64",
            rogue_bytes,
            true,
            REMOTE_DESKTOP_IPC_PROTOCOL_VERSION,
            REMOTE_DESKTOP_IPC_PROTOCOL_VERSION,
            Some("9.0.0"),
            None,
        )],
    );
    fs::write(
        plugin_dir.join(SIGNED_MANIFEST_CACHE_FILE),
        serde_json::to_vec(&future_min).unwrap(),
    )
    .unwrap();
    let s3 = sharing
        .service(
            profile,
            &json!({}),
            0,
            true,
            &json!({"action": "status"}),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(s3["installed"], false);
    assert_eq!(s3["reason"], "version_mismatch");

    // Reinstall recovers cleanly, scrubs enabled=false, and preserves other plugins in registry.json.
    let s4 = sharing
        .service(
            profile,
            &json!({}),
            0,
            true,
            &json!({"action": "install", "confirmed": true, "revision": s3["revision"]}),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(s4["state"], "off");
    assert_eq!(s4["installed"], true);
    assert_eq!(s4["enabled"], false);
    let reg: Value =
        serde_json::from_slice(&fs::read(base_dir.join(REGISTRY_FILE)).unwrap()).unwrap();
    assert_eq!(reg["plugins"][REMOTE_DESKTOP_PLUGIN_ID]["enabled"], false);
    assert_eq!(reg["plugins"]["sh.kettu.other-plugin"]["enabled"], true);
}

#[test]
fn start_disconnect_all_stop_and_runtime_cutoffs_enforced() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path();
    let (good_pair, trusted_key) = generate_ed25519();
    let valid_bytes = b"official-rd-binary-v1.0.0";
    let manifest = sign_release_manifest(
        &good_pair,
        "1.0.0",
        vec![make_rd_entry(
            "1.0.0",
            "darwin",
            "arm64",
            valid_bytes,
            true,
            REMOTE_DESKTOP_IPC_PROTOCOL_VERSION,
            REMOTE_DESKTOP_IPC_PROTOCOL_VERSION,
            None,
            None,
        )],
    );

    // Pre-install verified v1 release manifest on disk.
    let base_dir = profile.join(NATIVE_PLUGINS_DIR);
    let plugin_dir = base_dir.join(REMOTE_DESKTOP_PLUGIN_ID);
    let ver_dir = plugin_dir.join("1.0.0");
    fs::create_dir_all(&ver_dir).unwrap();
    fs::write(ver_dir.join("kettu-remote-desktop"), valid_bytes).unwrap();
    fs::write(
        plugin_dir.join(SIGNED_MANIFEST_CACHE_FILE),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    fs::write(
        base_dir.join(REGISTRY_FILE),
        serde_json::to_vec(&json!({
            "version": 1,
            "plugins": {
                "sh.kettu.remote-desktop": {
                    "installed": true,
                    "enabled": false,
                    "version": "1.0.0",
                    "binaryName": "kettu-remote-desktop",
                    "sha256": sha256_hex(valid_bytes),
                    "sizeBytes": valid_bytes.len(),
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    // Without Data Lane attached: start when listening=false returns not_listening;
    // A socket without a usable Data Lane cannot authorize a helper launch.
    let (f0, _) = noop_fetcher();
    let mut no_lane = build_test_sharing(
        "darwin",
        "arm64",
        "1.0.0",
        vec![trusted_key.clone()],
        f0,
        MockHelperControl::new("1.0.0", true, true).bridge(),
        None,
    );
    let st0 = no_lane
        .service(
            profile,
            &json!({}),
            0,
            false,
            &json!({"action": "status"}),
            &mut |_| {},
        )
        .unwrap();
    let not_listening = no_lane
        .service(
            profile,
            &json!({}),
            0,
            false,
            &json!({"action": "start", "confirmed": true, "revision": st0["revision"]}),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(not_listening["state"], "failed");
    assert_eq!(not_listening["reason"], "not_listening");

    let st1 = no_lane
        .service(
            profile,
            &json!({}),
            0,
            true,
            &json!({"action": "status"}),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(st1["listening"], true);
    assert_eq!(st1["installed"], true);
    let missing = no_lane
        .service(
            profile,
            &json!({}),
            0,
            true,
            &json!({"action": "start", "confirmed": true, "revision": st1["revision"]}),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(missing["state"], "failed");
    assert_eq!(missing["enabled"], false);
    assert_eq!(missing["reason"], "not_listening");

    // Full lifecycle with mock helper + mock Data Lane.
    let (f1, _) = noop_fetcher();
    let helper_ctrl = MockHelperControl::new("1.0.0", true, true);
    let lane_ctrl = MockDataLaneControl::default();
    let mut sharing = build_test_sharing(
        "darwin",
        "arm64",
        "1.0.0",
        vec![trusted_key],
        f1,
        helper_ctrl.bridge(),
        Some(lane_ctrl.attachment()),
    );

    let s0 = sharing
        .service(
            profile,
            &json!({}),
            0,
            true,
            &json!({"action": "status"}),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(s0["state"], "off");

    let started = sharing
        .service(
            profile,
            &json!({}),
            0,
            true,
            &json!({"action": "start", "confirmed": true, "revision": s0["revision"]}),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(started["state"], "ready");
    assert_eq!(started["enabled"], true);
    assert_eq!(started["permissionsReady"], true);
    assert!(lane_ctrl.registered.load(Ordering::SeqCst));

    // Simulate two connected viewers with control character in name.
    *lane_ctrl.viewers.lock().unwrap() = ViewerSummary {
        viewer_count: 2,
        controller: Some("Alice\x07  MacBook".to_owned()),
        mode: Some(SharingMode::Control),
    };
    let active = sharing
        .service(
            profile,
            &json!({}),
            0,
            true,
            &json!({"action": "status"}),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(active["state"], "sharing");
    assert_eq!(active["viewerCount"], 2);
    assert_eq!(active["controller"], "Alice MacBook");
    assert_eq!(active["mode"], "control");

    // disconnectAll disconnects viewers while keeping sharing enabled and ready.
    let mut pushed = Vec::new();
    let after_disc = sharing
        .service(
            profile,
            &json!({}),
            0,
            true,
            &json!({"action": "disconnectAll"}),
            &mut |v| pushed.push(v),
        )
        .unwrap();
    assert_eq!(after_disc["state"], "ready");
    assert_eq!(after_disc["enabled"], true);
    assert_eq!(after_disc["viewerCount"], 0);
    assert!(after_disc.get("controller").is_none());
    assert_eq!(pushed.len(), 1);
    assert_eq!(pushed[0]["state"], "ready");

    // Permission revocation on macOS revokes Data Lane and transitions to failed(permissions_required).
    helper_ctrl
        .state
        .lock()
        .unwrap()
        .permissions
        .screen_recording = false;
    let mut revoke_pushed = Vec::new();
    sharing.handle_runtime_update(&mut |v| revoke_pushed.push(v));
    assert!(!lane_ctrl.registered.load(Ordering::SeqCst));
    assert_eq!(lane_ctrl.revoke_count.load(Ordering::SeqCst), 1);
    assert_eq!(revoke_pushed.last().unwrap()["state"], "failed");
    assert_eq!(
        revoke_pushed.last().unwrap()["reason"],
        "permissions_required"
    );

    // Helper crash during active sharing revokes Data Lane immediately.
    helper_ctrl
        .state
        .lock()
        .unwrap()
        .permissions
        .screen_recording = true;
    let pre_restart = sharing
        .service(
            profile,
            &json!({}),
            0,
            true,
            &json!({"action": "status"}),
            &mut |_| {},
        )
        .unwrap();
    let restarted = sharing
        .service(
            profile,
            &json!({}),
            0,
            true,
            &json!({"action": "start", "confirmed": true, "revision": pre_restart["revision"]}),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(restarted["state"], "ready");

    *helper_ctrl.run_state.lock().unwrap() = HelperRunState::Failed(HelperFailureReason::Crashed);
    let mut crash_pushed = Vec::new();
    sharing.handle_runtime_update(&mut |v| crash_pushed.push(v));
    assert!(!lane_ctrl.registered.load(Ordering::SeqCst));
    assert_eq!(crash_pushed.last().unwrap()["state"], "failed");

    // Listener loss between probe and completion must not re-enable the lane.
    *helper_ctrl.run_state.lock().unwrap() = HelperRunState::Off;
    let revision = sharing.revision();
    let super::Dispatch::Start(task) = sharing
        .dispatch(
            profile,
            &json!({}),
            0,
            true,
            &json!({"action": "start", "confirmed": true, "revision": revision}),
            &mut |_| {},
        )
        .unwrap()
    else {
        panic!("expected an asynchronous start");
    };
    let generation = task.generation();
    let pending = task.run();
    assert!(pending.live_state.is_ok());
    sharing.sync_listening(false, &mut |_| {});
    let stopped = sharing.finish_start(generation, Some(pending)).unwrap();
    assert_eq!(stopped["state"], "off");
    assert_eq!(stopped["enabled"], false);
    assert!(!lane_ctrl.registered.load(Ordering::SeqCst));
    assert!(!sharing.active());

    // Close blocks all subsequent requests with operation_restricted.
    sharing.close();
    assert_eq!(
        sharing.service(
            profile,
            &json!({}),
            0,
            false,
            &json!({"action": "status"}),
            &mut |_| {}
        ),
        Err(OPERATION_RESTRICTED)
    );
}

#[test]
fn download_route_honors_github_only_and_cloud_disabled_and_sanitized_env_drops_secrets() {
    let github_route = DownloadRoute {
        download_source: DownloadSource::Github,
        cloud_enabled: true,
    };
    let urls = resolve_channel_manifest_urls(REMOTE_DESKTOP_PLUGIN_ID, &github_route);
    assert_eq!(urls.len(), 1);
    assert!(urls[0].url.starts_with("https://github.com/"));

    let no_cloud_route = DownloadRoute {
        download_source: DownloadSource::Auto,
        cloud_enabled: false,
    };
    let urls2 = resolve_channel_manifest_urls(REMOTE_DESKTOP_PLUGIN_ID, &no_cloud_route);
    assert_eq!(urls2.len(), 1);
    assert!(urls2[0].url.starts_with("https://github.com/"));

    let bin_urls = resolve_binary_urls(
        &super::manifest::DownloadUrls {
            mirror: Some("https://download.kettu.sh/bin".to_owned()),
            github: Some("https://github.com/KettuAI/plugins/releases/download/v1/bin".to_owned()),
            direct: None,
        },
        &no_cloud_route,
    );
    assert_eq!(bin_urls.len(), 1);
    assert!(bin_urls[0].url.starts_with("https://github.com/"));

    // Canonical JSON sorts keys deterministically.
    assert_eq!(
        canonical_json(&json!({"b": 1, "a": {"d": 2, "c": 3}})),
        r#"{"a":{"c":3,"d":2},"b":1}"#
    );

    // Entry binary signature verifies exact name + bytes.
    let (pair, pub_key) = generate_ed25519();
    let payload = b"binary-bytes";
    let sig = sign_entry_binary(&pair, "kettu-remote-desktop", payload);
    assert!(verify_entry_binary_signature(
        "kettu-remote-desktop",
        payload,
        &sig,
        &[pub_key.clone()]
    ));
    assert!(!verify_entry_binary_signature(
        "kettu-remote-desktop.exe",
        payload,
        &sig,
        &[pub_key]
    ));

    // Sanitized env excludes secrets and dev overrides.
    let env_win = sanitized_native_env("win32");
    assert!(env_win.contains_key("PATH"));
    assert!(!env_win.contains_key("ANTHROPIC_API_KEY"));
    assert!(!env_win.contains_key("OPENAI_API_KEY"));
    assert!(!env_win.contains_key("KETTU_REMOTE_DESKTOP_BIN"));

    let env_mac = sanitized_native_env("darwin");
    assert_eq!(
        env_mac.get("PATH").map(String::as_str),
        Some("/usr/bin:/bin:/usr/sbin:/sbin")
    );
    assert!(!env_mac.contains_key("KETTU_REMOTE_DESKTOP_BIN"));
}

#[test]
fn hardlinked_binary_under_native_plugins_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path();
    let (pair, trusted_key) = generate_ed25519();
    let bytes = b"official-rd-binary-hardlink-test";
    let platform = "darwin";
    let manifest = sign_channel_manifest(
        &pair,
        vec![make_rd_entry(
            "1.0.0",
            platform,
            "arm64",
            bytes,
            true,
            REMOTE_DESKTOP_IPC_PROTOCOL_VERSION,
            REMOTE_DESKTOP_IPC_PROTOCOL_VERSION,
            None,
            None,
        )],
    );

    let base_dir = profile.join(NATIVE_PLUGINS_DIR);
    let plugin_dir = base_dir.join(REMOTE_DESKTOP_PLUGIN_ID);
    let ver_dir = plugin_dir.join("1.0.0");
    fs::create_dir_all(&ver_dir).unwrap();
    let bin_path = ver_dir.join("kettu-remote-desktop");
    fs::write(&bin_path, bytes).unwrap();
    let alias_path = profile.join("external-hardlink");
    fs::hard_link(&bin_path, &alias_path).unwrap();
    fs::write(
        plugin_dir.join(SIGNED_MANIFEST_CACHE_FILE),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    fs::write(
        base_dir.join(REGISTRY_FILE),
        serde_json::to_vec(&json!({
            "version": 1,
            "plugins": {
                "sh.kettu.remote-desktop": {
                    "installed": true,
                    "enabled": false,
                    "version": "1.0.0",
                    "binaryName": "kettu-remote-desktop",
                    "sha256": sha256_hex(bytes),
                    "sizeBytes": bytes.len(),
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let (fetcher, _) = noop_fetcher();
    let mut sharing = build_test_sharing(
        platform,
        "arm64",
        "1.0.0",
        vec![trusted_key],
        fetcher,
        MockHelperControl::new("1.0.0", true, true).bridge(),
        None,
    );
    let snap = sharing
        .service(
            profile,
            &json!({}),
            0,
            false,
            &json!({"action": "status"}),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(snap["installed"], false);
    assert_eq!(snap["reason"], "verification_failed");
}
