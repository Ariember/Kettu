use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use reqwest::Url;
use serde_json::{Value, json};
use std::sync::atomic::AtomicBool;

use super::super::store::{AccountLoadState, account_file, read_account_state, write_file_atomic};
use super::super::vault::{CredentialCipher, SecretBytes, open_account_token, seal_account_token};
use super::super::{AccountLimits, with_profile_state};
use super::{
    EXPIRY_MARGIN_MS, HttpResponse, LockOptions, LoopbackDecision, MAX_TOKEN_RESPONSE_BYTES,
    OFFICIAL_TOKEN_ENDPOINT, ParsedTokenResponse, ProxyRoute, TokenTransport, build_authorize_url,
    encode_code_exchange_form, encode_refresh_form, encode_revoke_form, new_pkce, new_state,
    parse_loopback_callback, parse_me_limits, persist_new_sign_in, refresh_lock_file, refresh_with,
    resolve_proxy_for_host, validate_official_page_url, validate_official_token_endpoint,
};

struct TestXorCipher {
    available: bool,
    tag: u8,
}

impl TestXorCipher {
    fn enabled() -> Self {
        Self {
            available: true,
            tag: 0x5a,
        }
    }

    fn disabled() -> Self {
        Self {
            available: false,
            tag: 0x5a,
        }
    }
}

impl CredentialCipher for TestXorCipher {
    fn available(&self) -> bool {
        self.available
    }

    fn encrypt(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
        if !self.available {
            return Err("operation_restricted");
        }
        let mut out = Vec::with_capacity(plaintext.len() + 2);
        out.push(b'T');
        out.push(self.tag);
        for &b in plaintext {
            out.push(b ^ self.tag);
        }
        Ok(out)
    }

    fn decrypt(&self, ciphertext: &[u8]) -> Result<Vec<u8>, &'static str> {
        if !self.available {
            return Err("operation_restricted");
        }
        if ciphertext.len() < 2 || ciphertext[0] != b'T' || ciphertext[1] != self.tag {
            return Err("request_failed");
        }
        Ok(ciphertext[2..].iter().map(|&b| b ^ self.tag).collect())
    }
}

struct RecordedCall {
    url: String,
    proxy: Option<String>,
    client_id: String,
    refresh_token: String,
}

struct FakeTransport<F>
where
    F: Fn(&Url, &str, &str) -> Result<HttpResponse, &'static str> + Send + Sync,
{
    calls: Mutex<Vec<RecordedCall>>,
    handler: F,
}

impl<F> FakeTransport<F>
where
    F: Fn(&Url, &str, &str) -> Result<HttpResponse, &'static str> + Send + Sync,
{
    fn new(handler: F) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            handler,
        }
    }

    fn call_count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }

    fn calls(&self) -> Vec<(String, String, String)> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .map(|c| (c.url.clone(), c.client_id.clone(), c.refresh_token.clone()))
            .collect()
    }

    fn proxies(&self) -> Vec<Option<String>> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .map(|c| c.proxy.clone())
            .collect()
    }
}

impl<F> TokenTransport for FakeTransport<F>
where
    F: Fn(&Url, &str, &str) -> Result<HttpResponse, &'static str> + Send + Sync,
{
    fn post_refresh(
        &self,
        endpoint: &Url,
        proxy: &ProxyRoute,
        client_id: &str,
        refresh_token: &SecretBytes,
    ) -> Result<HttpResponse, &'static str> {
        let token = refresh_token.as_str().unwrap().to_owned();
        let proxy_val = match proxy {
            ProxyRoute::Direct => None,
            ProxyRoute::Proxy(secret) => Some(secret.as_str().unwrap().to_owned()),
        };
        self.calls.lock().unwrap().push(RecordedCall {
            url: endpoint.as_str().to_owned(),
            proxy: proxy_val,
            client_id: client_id.to_owned(),
            refresh_token: token.clone(),
        });
        (self.handler)(endpoint, client_id, &token)
    }
}

fn json_response(status: u16, value: &Value) -> HttpResponse {
    HttpResponse {
        status,
        body: serde_json::to_vec(value).unwrap(),
    }
}

fn write_account_doc(
    profile: &Path,
    account_id: &str,
    email: &str,
    refresh_token: &str,
    cipher: &dyn CredentialCipher,
) {
    let file = account_file(profile);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let sealed = seal_account_token(refresh_token, cipher).unwrap();
    let doc = json!({
        "version": 1,
        "profile": {
            "id": account_id,
            "email": email,
            "name": "Dev User",
            "avatarUrl": "https://www.kettu.sh/avatars/dev.png?v=1",
        },
        "subscription": "active",
        "token": sealed.token,
        "encrypted": sealed.encrypted,
        "plainText": sealed.plain_text,
    });
    let mut bytes = serde_json::to_string_pretty(&doc).unwrap();
    bytes.push('\n');
    write_file_atomic(&file, bytes.as_bytes()).unwrap();
}

fn env_from<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
    let map: HashMap<&str, &str> = vars.iter().copied().collect();
    move |key: &str| map.get(key).map(|v| (*v).to_owned())
}

fn test_lock_options<'a>(
    now_ms: &'a dyn Fn() -> i64,
    is_pid_running: &'a dyn Fn(u32) -> bool,
) -> LockOptions<'a> {
    LockOptions {
        wait_timeout: Duration::from_millis(250),
        retry_delay: Duration::from_millis(10),
        stale_ms: 5_000,
        corrupt_grace_ms: 100,
        now_ms,
        is_pid_running,
    }
}

#[test]
fn cached_access_is_bound_to_account_and_grant_and_coalesces_refusals() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let cipher = TestXorCipher::enabled();
    write_account_doc(path, "acct-a", "a@example.test", "initial", &cipher);
    let transport = FakeTransport::new(|_, _, token| {
        Ok(json_response(
            200,
            &json!({
                "access_token":"synthetic-access","refresh_token":format!("{token}x"),
                "expires_in":3600,
            }),
        ))
    });
    let now = std::cell::Cell::new(1_700_000_000_000);
    let clock = || now.get();
    let opts = test_lock_options(&clock, &|_| false);
    let get = |refused: Option<&super::Access>| {
        super::access_with(
            path,
            &json!({}),
            refused,
            &cipher,
            &transport,
            &env_from(&[]),
            &opts,
        )
        .unwrap()
    };
    let first = get(None);
    assert!(Arc::ptr_eq(&first, &get(None)));
    let rotated = get(Some(&first));
    assert!(Arc::ptr_eq(&rotated, &get(Some(&first))));
    assert_eq!(transport.call_count(), 2);
    now.set(rotated.expires_at);
    let latest = get(None);
    assert!(!Arc::ptr_eq(&rotated, &latest));
    assert!(latest.matches_account("acct-a"));
    write_account_doc(path, "acct-b", "b@example.test", "different", &cipher);
    assert!(get(None).matches_account("acct-b"));
    assert_eq!(transport.call_count(), 4);
    assert_eq!(
        super::save_me(path, &latest, &json!({"account":{"id":"acct-a"}})),
        Err("conflict")
    );
    super::clear(path);
}

#[test]
fn rotates_sealed_grant_atomically_never_persists_access_and_redacts_debug() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("Oinas");
    fs::create_dir(&profile).unwrap();

    let cipher = TestXorCipher::enabled();
    write_account_doc(
        &profile,
        "acct-rotate-1",
        "dev@example.test",
        "refresh-canary-1",
        &cipher,
    );

    let transport = FakeTransport::new(|_url, _client_id, token| {
        assert_eq!(token, "refresh-canary-1");
        Ok(json_response(
            200,
            &json!({
                "token_type": "Bearer",
                "access_token": "access-secret-canary-2",
                "refresh_token": "refresh-canary-2",
                "expires_in": 3600,
                "account": { "id": "acct-rotate-1" },
            }),
        ))
    });

    let now = || 1_700_000_000_000i64;
    let alive = |_: u32| false;
    let opts = test_lock_options(&now, &alive);
    let raw = json!({ "version": 1, "cloud": { "enabled": true } });

    let access = refresh_with(&profile, &raw, &cipher, &transport, &env_from(&[]), &opts).unwrap();
    assert_eq!(access.token.as_str().unwrap(), "access-secret-canary-2");
    assert_eq!(
        access.expires_at,
        1_700_000_000_000 + 3_600_000 - EXPIRY_MARGIN_MS
    );
    assert!(!access.is_expired_at(access.expires_at - 1));
    assert!(access.is_expired_at(access.expires_at));

    let debug_text = format!("{access:?}");
    assert!(
        !debug_text.contains("access-secret-canary-2"),
        "Access debug leaked access token: {debug_text}"
    );
    assert!(
        !debug_text.contains("refresh-canary"),
        "Access debug leaked refresh token: {debug_text}"
    );

    assert_eq!(
        transport.calls(),
        vec![(
            OFFICIAL_TOKEN_ENDPOINT.to_owned(),
            "kettu-desktop".to_owned(),
            "refresh-canary-1".to_owned(),
        )]
    );

    // Persisted account.json contains the sealed rotated refresh token and never the access token.
    let raw_disk = fs::read_to_string(account_file(&profile)).unwrap();
    for forbidden in [
        "access-secret-canary-2",
        "access_token",
        "accessToken",
        "expiresAt",
        "refresh-canary-1",
        "refresh-canary-2",
    ] {
        assert!(
            !raw_disk.contains(forbidden),
            "account.json leaked or failed to seal {forbidden}: {raw_disk}"
        );
    }

    let AccountLoadState::SignedIn(stored) = read_account_state(&profile) else {
        panic!("expected signed-in stored account");
    };
    assert_eq!(stored.profile.id, "acct-rotate-1");
    assert_eq!(stored.profile.email, "dev@example.test");
    assert_eq!(stored.profile.name.as_deref(), Some("Dev User"));
    assert_eq!(stored.subscription, "active");
    assert!(stored.encrypted);
    assert!(!stored.plain_text);
    assert_eq!(
        open_account_token(&stored, &cipher)
            .unwrap()
            .as_str()
            .unwrap(),
        "refresh-canary-2"
    );

    // Cross-process refresh lock file is released after completion.
    assert!(!refresh_lock_file(&profile).exists());
}

#[test]
fn expiry_margin_clamping_and_invalid_expiry_rejection() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("Oinas");
    fs::create_dir(&profile).unwrap();

    let cipher = TestXorCipher::disabled();
    write_account_doc(
        &profile,
        "acct-exp-1",
        "exp@example.test",
        "refresh-exp-1",
        &cipher,
    );
    let raw = json!({ "version": 1, "cloud": { "enabled": true } });
    let now = || 1_700_000_000_000i64;
    let alive = |_: u32| false;
    let opts = test_lock_options(&now, &alive);

    // Short TTL smaller than EXPIRY_MARGIN_MS clamps to now_ms (immediately expired).
    let short_transport = FakeTransport::new(|_, _, _| {
        Ok(json_response(
            200,
            &json!({
                "access_token": "access-short",
                "refresh_token": "refresh-exp-2",
                "expires_in": 30,
            }),
        ))
    });
    let access = refresh_with(
        &profile,
        &raw,
        &cipher,
        &short_transport,
        &env_from(&[]),
        &opts,
    )
    .unwrap();
    assert_eq!(access.expires_at, 1_700_000_000_000);
    assert!(access.is_expired_at(1_700_000_000_000));

    // Invalid expires_in values must fail without overwriting disk.
    let before = fs::read_to_string(account_file(&profile)).unwrap();
    for bad_expires in [
        json!(0),
        json!(-10),
        json!("3600"),
        json!(null),
        json!(1e20),
    ] {
        let bad_transport = FakeTransport::new(|_, _, _| {
            Ok(json_response(
                200,
                &json!({
                    "access_token": "access-bad",
                    "refresh_token": "refresh-bad",
                    "expires_in": bad_expires,
                }),
            ))
        });
        assert_eq!(
            refresh_with(
                &profile,
                &raw,
                &cipher,
                &bad_transport,
                &env_from(&[]),
                &opts
            )
            .unwrap_err(),
            "request_failed"
        );
        assert_eq!(fs::read_to_string(account_file(&profile)).unwrap(), before);
    }
}

#[test]
fn error_classification_redirects_limits_and_response_account_mismatch() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("Oinas");
    fs::create_dir(&profile).unwrap();

    let cipher = TestXorCipher::enabled();
    write_account_doc(
        &profile,
        "acct-err-1",
        "err@example.test",
        "refresh-err-1",
        &cipher,
    );
    let before = fs::read_to_string(account_file(&profile)).unwrap();
    let raw = json!({ "version": 1, "cloud": { "enabled": true } });
    let now = || 1_700_000_000_000i64;
    let alive = |_: u32| false;
    let opts = test_lock_options(&now, &alive);

    // Explicit 4xx revocation/expiry -> operation_restricted.
    for (status, body) in [
        (
            400,
            json!({ "error": "invalid_grant", "reason": "expired" }),
        ),
        (
            400,
            json!({ "error": "invalid_grant", "reason": "refresh_token_reused" }),
        ),
        (403, json!({ "error": "account_disabled" })),
    ] {
        let transport = FakeTransport::new(|_, _, _| Ok(json_response(status, &body)));
        assert_eq!(
            refresh_with(&profile, &raw, &cipher, &transport, &env_from(&[]), &opts).unwrap_err(),
            "operation_restricted"
        );
        assert_eq!(fs::read_to_string(account_file(&profile)).unwrap(), before);
    }

    // Redirects, transient 5xx/408/429, transport error, oversized body, malformed JSON,
    // non-bearer token_type, control-char tokens, and mismatched response account IDs all fail
    // with request_failed and preserve original disk state.
    let failure_cases: Vec<Result<HttpResponse, &'static str>> = vec![
        Err("request_failed"),
        Ok(HttpResponse {
            status: 302,
            body: Vec::new(),
        }),
        Ok(HttpResponse {
            status: 307,
            body: Vec::new(),
        }),
        Ok(json_response(408, &json!({ "error": "timeout" }))),
        Ok(json_response(429, &json!({ "error": "rate_limited" }))),
        Ok(json_response(500, &json!({ "error": "invalid_grant" }))),
        Ok(json_response(
            503,
            &json!({ "error": "temporarily_unavailable" }),
        )),
        Ok(HttpResponse {
            status: 200,
            body: vec![b' '; MAX_TOKEN_RESPONSE_BYTES + 1],
        }),
        Ok(HttpResponse {
            status: 200,
            body: b"{invalid".to_vec(),
        }),
        Ok(json_response(
            200,
            &json!({
                "token_type": "Basic",
                "access_token": "access-ok",
                "refresh_token": "refresh-ok",
                "expires_in": 3600,
            }),
        )),
        Ok(json_response(
            200,
            &json!({
                "access_token": "bad\ntoken",
                "refresh_token": "refresh-ok",
                "expires_in": 3600,
            }),
        )),
        Ok(json_response(
            200,
            &json!({
                "access_token": "access-ok",
                "refresh_token": "refresh-ok",
                "expires_in": 3600,
                "account": { "id": "acct-wrong" },
            }),
        )),
        Ok(json_response(
            200,
            &json!({
                "access_token": "access-ok",
                "refresh_token": "refresh-ok",
                "expires_in": 3600,
                "account_id": "acct-wrong",
            }),
        )),
        Ok(json_response(
            200,
            &json!({
                "access_token": "access-ok",
                "refresh_token": "refresh-ok",
                "expires_in": 3600,
                "sub": "acct-wrong",
            }),
        )),
    ];

    for case in failure_cases {
        let transport = FakeTransport::new(|_, _, _| match &case {
            Ok(resp) => Ok(HttpResponse {
                status: resp.status,
                body: resp.body.clone(),
            }),
            Err(err) => Err(*err),
        });
        assert_eq!(
            refresh_with(&profile, &raw, &cipher, &transport, &env_from(&[]), &opts).unwrap_err(),
            "request_failed"
        );
        assert_eq!(fs::read_to_string(account_file(&profile)).unwrap(), before);
    }
}

#[test]
fn preflight_endpoint_allowlist_proxy_and_config_enforce_bounds_before_effects() {
    // Endpoint allowlist strictly permits only https://www.kettu.sh/api/oauth/token.
    assert!(validate_official_token_endpoint(OFFICIAL_TOKEN_ENDPOINT).is_ok());
    for bad_url in [
        "http://www.kettu.sh/api/oauth/token",
        "https://kettu.sh/api/oauth/token",
        "https://evil.kettu.sh/api/oauth/token",
        "https://www.kettu.sh:8443/api/oauth/token",
        "https://user:pass@www.kettu.sh/api/oauth/token",
        "https://www.kettu.sh/api/oauth/token?extra=1",
        "https://www.kettu.sh/api/oauth/token#frag",
        "https://www.kettu.sh/api/v1/me",
        "https://127.0.0.1/api/oauth/token",
    ] {
        assert_eq!(
            validate_official_token_endpoint(bad_url).unwrap_err(),
            "operation_restricted",
            "expected endpoint allowlist rejection for {bad_url}"
        );
    }

    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("Oinas");
    fs::create_dir(&profile).unwrap();
    let cipher = TestXorCipher::enabled();
    write_account_doc(
        &profile,
        "acct-pre-1",
        "pre@example.test",
        "refresh-pre-1",
        &cipher,
    );

    let transport = FakeTransport::new(|_, _, _| {
        Ok(json_response(
            200,
            &json!({
                "access_token": "access-pre-2",
                "refresh_token": "refresh-pre-2",
                "expires_in": 3600,
            }),
        ))
    });
    let now = || 1_700_000_000_000i64;
    let alive = |_: u32| false;
    let opts = test_lock_options(&now, &alive);

    // Cloud off -> operation_restricted, zero requests.
    let cloud_off = json!({ "version": 1, "cloud": { "enabled": false } });
    assert_eq!(
        refresh_with(
            &profile,
            &cloud_off,
            &cipher,
            &transport,
            &env_from(&[]),
            &opts
        )
        .unwrap_err(),
        "operation_restricted"
    );

    // Malformed settings or unsupported proxy modes -> request_failed before any network or lock effect.
    for invalid_raw in [
        json!("bad"),
        json!({ "version": 2 }),
        json!({ "version": 1, "unread": true }),
        json!({ "version": 1, "cloud": "yes" }),
        json!({ "version": 1, "proxy": "http://proxy:8080" }),
        json!({ "version": 1, "proxy": { "mode": "pac" } }),
        json!({ "version": 1, "proxy": { "mode": "custom", "url": "socks5://127.0.0.1:1080" } }),
    ] {
        assert_eq!(
            refresh_with(
                &profile,
                &invalid_raw,
                &cipher,
                &transport,
                &env_from(&[]),
                &opts,
            )
            .unwrap_err(),
            "request_failed",
            "expected request_failed for {invalid_raw}"
        );
    }

    // Non-official KETTU_ACCOUNT_URL overrides are restricted; unsupported env proxy schemes fail cleanly.
    let cloud_on = json!({ "version": 1, "cloud": { "enabled": true } });
    for env_vars in [
        &[("KETTU_ACCOUNT_URL", "https://staging.kettu.sh")][..],
        &[("KETTU_ACCOUNT_URL", "http://www.kettu.sh")][..],
    ] {
        assert_eq!(
            refresh_with(
                &profile,
                &cloud_on,
                &cipher,
                &transport,
                &env_from(env_vars),
                &opts,
            )
            .unwrap_err(),
            "operation_restricted",
            "expected operation_restricted for env {env_vars:?}"
        );
    }
    assert_eq!(
        refresh_with(
            &profile,
            &cloud_on,
            &cipher,
            &transport,
            &env_from(&[("all_proxy", "socks5://127.0.0.1:1080")]),
            &opts,
        )
        .unwrap_err(),
        "request_failed"
    );
    assert_eq!(transport.call_count(), 0);
    assert!(!refresh_lock_file(&profile).exists());

    // Encrypted grant with unavailable cipher -> operation_restricted before any request.
    let disabled_cipher = TestXorCipher::disabled();
    assert_eq!(
        refresh_with(
            &profile,
            &cloud_on,
            &disabled_cipher,
            &transport,
            &env_from(&[]),
            &opts,
        )
        .unwrap_err(),
        "operation_restricted"
    );
    assert_eq!(transport.call_count(), 0);

    // proxy.mode == "off" ignores env proxy; official KETTU_ACCOUNT_URL works directly.
    let proxy_off = json!({
        "version": 1,
        "cloud": { "enabled": true },
        "proxy": { "mode": "off" },
    });
    let access = refresh_with(
        &profile,
        &proxy_off,
        &cipher,
        &transport,
        &env_from(&[
            ("HTTPS_PROXY", "http://127.0.0.1:8080"),
            ("KETTU_ACCOUNT_URL", "https://www.kettu.sh/"),
        ]),
        &opts,
    )
    .unwrap();
    assert_eq!(access.token.as_str().unwrap(), "access-pre-2");

    // Active HTTP env proxy is forwarded to the transport when not bypassed by NO_PROXY.
    let access_env_proxy = refresh_with(
        &profile,
        &cloud_on,
        &cipher,
        &transport,
        &env_from(&[
            ("HTTPS_PROXY", "http://127.0.0.1:8080"),
            ("NO_PROXY", "example.com,www.kettu.sh:8443"),
        ]),
        &opts,
    )
    .unwrap();
    assert_eq!(access_env_proxy.token.as_str().unwrap(), "access-pre-2");

    // NO_PROXY bypass with environment mode goes direct.
    let access2 = refresh_with(
        &profile,
        &cloud_on,
        &cipher,
        &transport,
        &env_from(&[
            ("HTTPS_PROXY", "http://127.0.0.1:8080"),
            ("NO_PROXY", ".kettu.sh"),
        ]),
        &opts,
    )
    .unwrap();
    assert_eq!(access2.token.as_str().unwrap(), "access-pre-2");

    // Custom plain and sealed networkProxy URLs are resolved locally with noProxy respected.
    let sealed_proxy = STANDARD.encode(cipher.encrypt(b"http://user:pass@127.0.0.1:8888").unwrap());
    let custom_sealed = json!({
        "version": 1,
        "cloud": { "enabled": true },
        "networkProxy": { "sealedUrl": sealed_proxy, "noProxy": "localhost" },
    });
    let access3 = refresh_with(
        &profile,
        &custom_sealed,
        &cipher,
        &transport,
        &env_from(&[]),
        &opts,
    )
    .unwrap();
    assert_eq!(access3.token.as_str().unwrap(), "access-pre-2");

    assert_eq!(
        transport.proxies(),
        vec![
            None,
            Some("http://127.0.0.1:8080".to_owned()),
            None,
            Some("http://user:pass@127.0.0.1:8888".to_owned()),
        ]
    );

    // Sealed proxy without an available OS cipher fails closed with operation_restricted.
    assert_eq!(
        resolve_proxy_for_host(
            &custom_sealed,
            "www.kettu.sh",
            443,
            &disabled_cipher,
            &env_from(&[]),
        )
        .unwrap_err(),
        "operation_restricted"
    );
}

#[test]
fn compares_original_sealed_grant_and_account_before_persisting() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("Oinas");
    fs::create_dir(&profile).unwrap();
    let cipher = TestXorCipher::enabled();
    let raw = json!({ "version": 1, "cloud": { "enabled": true } });
    let now = || 1_700_000_000_000i64;
    let alive = |_: u32| false;
    let opts = test_lock_options(&now, &alive);

    // Case 1: Signed out externally while refresh request is in flight -> never resurrect file.
    write_account_doc(
        &profile,
        "acct-cas-1",
        "cas@example.test",
        "refresh-cas-1",
        &cipher,
    );
    let sign_out_transport = FakeTransport::new(|_, _, _| {
        fs::remove_file(account_file(&profile)).unwrap();
        Ok(json_response(
            200,
            &json!({
                "access_token": "access-cas-2",
                "refresh_token": "refresh-cas-2",
                "expires_in": 3600,
            }),
        ))
    });
    assert_eq!(
        refresh_with(
            &profile,
            &raw,
            &cipher,
            &sign_out_transport,
            &env_from(&[]),
            &opts,
        )
        .unwrap_err(),
        "operation_restricted"
    );
    assert!(!account_file(&profile).exists());

    // Case 2: Switched to another account while refresh is in flight -> never clobber acct-2.
    write_account_doc(
        &profile,
        "acct-cas-1",
        "cas@example.test",
        "refresh-cas-1",
        &cipher,
    );
    let switch_transport = FakeTransport::new(|_, _, _| {
        write_account_doc(
            &profile,
            "acct-cas-2",
            "other@example.test",
            "refresh-other",
            &cipher,
        );
        Ok(json_response(
            200,
            &json!({
                "access_token": "access-cas-2",
                "refresh_token": "refresh-cas-2",
                "expires_in": 3600,
            }),
        ))
    });
    assert_eq!(
        refresh_with(
            &profile,
            &raw,
            &cipher,
            &switch_transport,
            &env_from(&[]),
            &opts,
        )
        .unwrap_err(),
        "operation_restricted"
    );
    let AccountLoadState::SignedIn(after_switch) = read_account_state(&profile) else {
        panic!("expected acct-cas-2 on disk");
    };
    assert_eq!(after_switch.profile.id, "acct-cas-2");
    assert_eq!(
        open_account_token(&after_switch, &cipher)
            .unwrap()
            .as_str()
            .unwrap(),
        "refresh-other"
    );

    // Case 3: Same account externally rotated to a newer sealed grant -> conflict, no clobber.
    write_account_doc(
        &profile,
        "acct-cas-1",
        "cas@example.test",
        "refresh-cas-1",
        &cipher,
    );
    let external_rotate_transport = FakeTransport::new(|_, _, _| {
        write_account_doc(
            &profile,
            "acct-cas-1",
            "cas@example.test",
            "refresh-external-new",
            &cipher,
        );
        Ok(json_response(
            200,
            &json!({
                "access_token": "access-cas-2",
                "refresh_token": "refresh-stale-2",
                "expires_in": 3600,
            }),
        ))
    });
    assert_eq!(
        refresh_with(
            &profile,
            &raw,
            &cipher,
            &external_rotate_transport,
            &env_from(&[]),
            &opts,
        )
        .unwrap_err(),
        "conflict"
    );
    let AccountLoadState::SignedIn(after_conflict) = read_account_state(&profile) else {
        panic!("expected external rotation to remain on disk");
    };
    assert_eq!(
        open_account_token(&after_conflict, &cipher)
            .unwrap()
            .as_str()
            .unwrap(),
        "refresh-external-new"
    );
}

#[test]
fn serializes_concurrent_rotations_by_profile_without_reusing_refresh_token() {
    let dir = tempfile::tempdir().unwrap();
    let profile = Arc::new(dir.path().join("Oinas"));
    fs::create_dir(profile.as_ref()).unwrap();

    let cipher = Arc::new(TestXorCipher::enabled());
    write_account_doc(
        profile.as_ref(),
        "acct-conc-1",
        "conc@example.test",
        "refresh-1",
        cipher.as_ref(),
    );

    let gate = Arc::new((Mutex::new((false, false)), Condvar::new()));
    let in_flight = Arc::new(AtomicUsize::new(0));
    let max_in_flight = Arc::new(AtomicUsize::new(0));
    let seen_tokens = Arc::new(Mutex::new(Vec::<String>::new()));

    let gate_t = Arc::clone(&gate);
    let in_flight_t = Arc::clone(&in_flight);
    let max_in_flight_t = Arc::clone(&max_in_flight);
    let seen_t = Arc::clone(&seen_tokens);

    let transport = Arc::new(FakeTransport::new(move |_url, _client_id, token| {
        let active = in_flight_t.fetch_add(1, Ordering::SeqCst) + 1;
        max_in_flight_t.fetch_max(active, Ordering::SeqCst);

        let call_index = {
            let mut seen = seen_t.lock().unwrap();
            seen.push(token.to_owned());
            seen.len()
        };

        if call_index == 1 {
            // Signal that thread 1 is inside the HTTP call and wait for release.
            let (lock, cv) = &*gate_t;
            let mut state = lock.lock().unwrap();
            state.0 = true;
            cv.notify_all();
            while !state.1 {
                state = cv.wait(state).unwrap();
            }
        }

        in_flight_t.fetch_sub(1, Ordering::SeqCst);

        let next_num = call_index + 1;
        Ok(json_response(
            200,
            &json!({
                "access_token": format!("access-{next_num}"),
                "refresh_token": format!("refresh-{next_num}"),
                "expires_in": 3600,
            }),
        ))
    }));

    let raw = Arc::new(json!({ "version": 1, "cloud": { "enabled": true } }));

    let p1 = Arc::clone(&profile);
    let c1 = Arc::clone(&cipher);
    let t1 = Arc::clone(&transport);
    let r1 = Arc::clone(&raw);
    let h1 = thread::spawn(move || {
        let now = || 1_700_000_000_000i64;
        let alive = |_: u32| false;
        let opts = LockOptions {
            wait_timeout: Duration::from_secs(5),
            retry_delay: Duration::from_millis(10),
            stale_ms: 60_000,
            corrupt_grace_ms: 500,
            now_ms: &now,
            is_pid_running: &alive,
        };
        refresh_with(
            p1.as_ref(),
            r1.as_ref(),
            c1.as_ref(),
            t1.as_ref(),
            &env_from(&[]),
            &opts,
        )
    });

    // Wait until thread 1 holds the profile lock inside post_refresh.
    {
        let (lock, cv) = &*gate;
        let mut state = lock.lock().unwrap();
        while !state.0 {
            state = cv.wait(state).unwrap();
        }
    }

    let p2 = Arc::clone(&profile);
    let c2 = Arc::clone(&cipher);
    let t2 = Arc::clone(&transport);
    let r2 = Arc::clone(&raw);
    let h2 = thread::spawn(move || {
        let now = || 1_700_000_001_000i64;
        let alive = |_: u32| false;
        let opts = LockOptions {
            wait_timeout: Duration::from_secs(5),
            retry_delay: Duration::from_millis(10),
            stale_ms: 60_000,
            corrupt_grace_ms: 500,
            now_ms: &now,
            is_pid_running: &alive,
        };
        refresh_with(
            p2.as_ref(),
            r2.as_ref(),
            c2.as_ref(),
            t2.as_ref(),
            &env_from(&[]),
            &opts,
        )
    });

    // Give thread 2 time to block on the per-profile lock, then verify single-flight invariant.
    thread::sleep(Duration::from_millis(40));
    assert_eq!(in_flight.load(Ordering::SeqCst), 1);
    assert_eq!(seen_tokens.lock().unwrap().as_slice(), &["refresh-1"]);

    // Release thread 1 so it persists refresh-2 and unlocks thread 2.
    {
        let (lock, cv) = &*gate;
        let mut state = lock.lock().unwrap();
        state.1 = true;
        cv.notify_all();
    }

    let res1 = h1.join().unwrap().unwrap();
    let res2 = h2.join().unwrap().unwrap();

    assert_eq!(max_in_flight.load(Ordering::SeqCst), 1);
    assert_eq!(
        seen_tokens.lock().unwrap().as_slice(),
        &["refresh-1", "refresh-2"]
    );
    assert_eq!(res1.token.as_str().unwrap(), "access-2");
    assert_eq!(res2.token.as_str().unwrap(), "access-3");

    let AccountLoadState::SignedIn(final_stored) = read_account_state(profile.as_ref()) else {
        panic!("expected final stored account");
    };
    assert_eq!(
        open_account_token(&final_stored, cipher.as_ref())
            .unwrap()
            .as_str()
            .unwrap(),
        "refresh-3"
    );
    assert!(!refresh_lock_file(profile.as_ref()).exists());
}

#[test]
fn cross_process_lock_blocks_on_live_holder_and_reclaims_stale_lock() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("Oinas");
    fs::create_dir(&profile).unwrap();

    let cipher = TestXorCipher::enabled();
    write_account_doc(
        &profile,
        "acct-lock-1",
        "lock@example.test",
        "refresh-lock-1",
        &cipher,
    );
    let raw = json!({ "version": 1, "cloud": { "enabled": true } });
    let transport = FakeTransport::new(|_, _, _| {
        Ok(json_response(
            200,
            &json!({
                "access_token": "access-lock-2",
                "refresh_token": "refresh-lock-2",
                "expires_in": 3600,
            }),
        ))
    });

    // Live cross-process lock held by another PID -> fails closed with conflict, zero requests.
    let lock_path = refresh_lock_file(&profile);
    let live_lock = json!({
        "pid": 999_999,
        "owner": "other-process-owner",
        "createdAt": 1_700_000_000_000i64,
        "updatedAt": 1_700_000_000_000i64,
    });
    fs::write(&lock_path, serde_json::to_vec(&live_lock).unwrap()).unwrap();

    let now = || 1_700_000_000_500i64;
    let alive = |pid: u32| pid == 999_999;
    let opts = LockOptions {
        wait_timeout: Duration::from_millis(60),
        retry_delay: Duration::from_millis(10),
        stale_ms: 60_000,
        corrupt_grace_ms: 500,
        now_ms: &now,
        is_pid_running: &alive,
    };
    assert_eq!(
        refresh_with(&profile, &raw, &cipher, &transport, &env_from(&[]), &opts).unwrap_err(),
        "conflict"
    );
    assert_eq!(transport.call_count(), 0);
    assert!(lock_path.is_file());

    // Once that PID is dead, stale lock is reclaimed and refresh succeeds.
    let dead = |_: u32| false;
    let reclaim_opts = test_lock_options(&now, &dead);
    let access = refresh_with(
        &profile,
        &raw,
        &cipher,
        &transport,
        &env_from(&[]),
        &reclaim_opts,
    )
    .unwrap();
    assert_eq!(access.token.as_str().unwrap(), "access-lock-2");
    assert_eq!(transport.call_count(), 1);
    assert!(!lock_path.exists());

    // Non-file lock path (directory) fails closed with operation_restricted.
    fs::create_dir(&lock_path).unwrap();
    assert_eq!(
        refresh_with(
            &profile,
            &raw,
            &cipher,
            &transport,
            &env_from(&[]),
            &reclaim_opts,
        )
        .unwrap_err(),
        "operation_restricted"
    );
    assert_eq!(transport.call_count(), 1);
}

#[test]
fn signed_out_corrupt_and_relative_profiles_fail_without_side_effects() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("Oinas");
    fs::create_dir(&profile).unwrap();
    let cipher = TestXorCipher::enabled();
    let raw = json!({ "version": 1, "cloud": { "enabled": true } });
    let transport = FakeTransport::new(|_, _, _| panic!("transport must not be called"));
    let now = || 1_700_000_000_000i64;
    let alive = |_: u32| false;
    let opts = test_lock_options(&now, &alive);

    // Relative profile path rejected.
    assert_eq!(
        refresh_with(
            Path::new("relative/Oinas"),
            &raw,
            &cipher,
            &transport,
            &env_from(&[]),
            &opts,
        )
        .unwrap_err(),
        "operation_restricted"
    );

    // Signed-out profile rejected without creating remote/.
    assert_eq!(
        refresh_with(&profile, &raw, &cipher, &transport, &env_from(&[]), &opts).unwrap_err(),
        "operation_restricted"
    );
    assert!(!profile.join("remote").exists());

    // Corrupt account.json rejected without quarantining or creating a lock file.
    let file = account_file(&profile);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, "{broken").unwrap();
    assert_eq!(
        refresh_with(&profile, &raw, &cipher, &transport, &env_from(&[]), &opts).unwrap_err(),
        "operation_restricted"
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), "{broken");
    assert!(!refresh_lock_file(&profile).exists());
}

#[test]
fn poisoned_tmp_sibling_fails_closed_and_form_encodes_special_chars() {
    let encoded = encode_refresh_form("kettu-desktop", "tok+a/b=c&d");
    assert_eq!(
        encoded.as_str().unwrap(),
        "grant_type=refresh_token&client_id=kettu-desktop&refresh_token=tok%2Ba%2Fb%3Dc%26d"
    );
    let revoke = encode_revoke_form("kettu-desktop", "tok+1");
    assert_eq!(
        revoke.as_str().unwrap(),
        "token=tok%2B1&token_type_hint=refresh_token&client_id=kettu-desktop"
    );
    let code_form = encode_code_exchange_form(
        "kettu-desktop",
        "code+1",
        "http://127.0.0.1:4321/callback",
        "verif_1",
    );
    assert!(
        code_form
            .as_str()
            .unwrap()
            .contains("grant_type=authorization_code")
    );

    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("Oinas");
    fs::create_dir(&profile).unwrap();
    let cipher = TestXorCipher::enabled();
    write_account_doc(
        &profile,
        "acct-tmp-1",
        "tmp@example.test",
        "refresh-tmp-1",
        &cipher,
    );
    let before = fs::read_to_string(account_file(&profile)).unwrap();
    let tmp_sibling = profile.join("remote").join("account.json.tmp");
    let raw = json!({ "version": 1, "cloud": { "enabled": true } });
    let now = || 1_700_000_000_000i64;
    let alive = |_: u32| false;
    let opts = test_lock_options(&now, &alive);

    // Poison account.json.tmp mid-flight (after preflight, before atomic persist).
    let transport = FakeTransport::new(|_, _, _| {
        fs::create_dir(&tmp_sibling).unwrap();
        Ok(json_response(
            200,
            &json!({
                "access_token": "access-tmp-2",
                "refresh_token": "refresh-tmp-2",
                "expires_in": 3600,
            }),
        ))
    });
    let err = refresh_with(&profile, &raw, &cipher, &transport, &env_from(&[]), &opts).unwrap_err();
    assert_eq!(err, "operation_restricted");
    assert_eq!(fs::read_to_string(account_file(&profile)).unwrap(), before);
    assert!(!refresh_lock_file(&profile).exists());
}

#[test]
fn concurrent_refreshes_on_distinct_profiles_do_not_block_each_other() {
    let dir = tempfile::tempdir().unwrap();
    let profile_a = Arc::new(dir.path().join("ProfileA"));
    let profile_b = dir.path().join("ProfileB");
    fs::create_dir(profile_a.as_ref()).unwrap();
    fs::create_dir(&profile_b).unwrap();

    let cipher = Arc::new(TestXorCipher::enabled());
    write_account_doc(
        profile_a.as_ref(),
        "acct-a",
        "a@example.test",
        "refresh-a-1",
        cipher.as_ref(),
    );
    write_account_doc(
        &profile_b,
        "acct-b",
        "b@example.test",
        "refresh-b-1",
        cipher.as_ref(),
    );

    let gate = Arc::new((Mutex::new((false, false)), Condvar::new()));
    let gate_a = Arc::clone(&gate);
    let transport_a = Arc::new(FakeTransport::new(move |_, _, token| {
        assert_eq!(token, "refresh-a-1");
        let (lock, cv) = &*gate_a;
        let mut state = lock.lock().unwrap();
        state.0 = true;
        cv.notify_all();
        while !state.1 {
            state = cv.wait(state).unwrap();
        }
        Ok(json_response(
            200,
            &json!({
                "access_token": "access-a-2",
                "refresh_token": "refresh-a-2",
                "expires_in": 3600,
            }),
        ))
    }));
    let transport_b = FakeTransport::new(|_, _, token| {
        assert_eq!(token, "refresh-b-1");
        Ok(json_response(
            200,
            &json!({
                "access_token": "access-b-2",
                "refresh_token": "refresh-b-2",
                "expires_in": 3600,
            }),
        ))
    });

    let raw = json!({ "version": 1, "cloud": { "enabled": true } });
    let pa = Arc::clone(&profile_a);
    let ca = Arc::clone(&cipher);
    let ta = Arc::clone(&transport_a);
    let ra = raw.clone();
    let ha = thread::spawn(move || {
        let now = || 1_700_000_000_000i64;
        let alive = |_: u32| false;
        let opts = test_lock_options(&now, &alive);
        refresh_with(
            pa.as_ref(),
            &ra,
            ca.as_ref(),
            ta.as_ref(),
            &env_from(&[]),
            &opts,
        )
    });

    // Wait until ProfileA is actively blocked inside its refresh call.
    {
        let (lock, cv) = &*gate;
        let mut state = lock.lock().unwrap();
        while !state.0 {
            state = cv.wait(state).unwrap();
        }
    }

    // ProfileB must complete immediately while ProfileA is still held.
    let now = || 1_700_000_000_000i64;
    let alive = |_: u32| false;
    let opts = test_lock_options(&now, &alive);
    let res_b = refresh_with(
        &profile_b,
        &raw,
        cipher.as_ref(),
        &transport_b,
        &env_from(&[]),
        &opts,
    )
    .unwrap();
    assert_eq!(res_b.token.as_str().unwrap(), "access-b-2");

    // Release ProfileA and verify it also completes cleanly.
    {
        let (lock, cv) = &*gate;
        let mut state = lock.lock().unwrap();
        state.1 = true;
        cv.notify_all();
    }
    let res_a = ha.join().unwrap().unwrap();
    assert_eq!(res_a.token.as_str().unwrap(), "access-a-2");
}

#[test]
fn pkce_authorize_url_and_loopback_callback_parsing_enforces_official_origins() {
    let (verifier, challenge) = new_pkce().unwrap();
    assert_eq!(verifier.as_str().unwrap().len(), 43);
    assert_eq!(challenge.len(), 43);
    let state = new_state().unwrap();
    assert_eq!(state.len(), 32);

    let url = build_authorize_url(
        "http://127.0.0.1:9999/callback",
        &challenge,
        &state,
        r#"{"kind":"desktop"}"#,
        true,
    )
    .unwrap();
    assert_eq!(url.scheme(), "https");
    assert_eq!(url.host_str(), Some("www.kettu.sh"));
    assert_eq!(url.path(), "/zh-CN/signin/app/");

    assert!(validate_official_page_url("https://www.kettu.sh/account/").is_ok());
    assert!(validate_official_page_url("https://www.kettu.sh/zh-CN/account/points/").is_ok());
    assert_eq!(
        validate_official_page_url("https://evil.example/account/").unwrap_err(),
        "operation_restricted"
    );
    assert_eq!(
        validate_official_page_url("https://www.kettu.sh/other").unwrap_err(),
        "operation_restricted"
    );

    assert_eq!(
        parse_loopback_callback(b"POST /callback HTTP/1.1\r\n\r\n", &state),
        LoopbackDecision::NotFound
    );
    assert_eq!(
        parse_loopback_callback(b"GET /other HTTP/1.1\r\n\r\n", &state),
        LoopbackDecision::NotFound
    );
    assert_eq!(
        parse_loopback_callback(
            b"GET /callback?state=wrong&code=abc HTTP/1.1\r\n\r\n",
            &state
        ),
        LoopbackDecision::WrongState
    );
    assert_eq!(
        parse_loopback_callback(
            format!("GET /callback?state={state} HTTP/1.1\r\n\r\n").as_bytes(),
            &state
        ),
        LoopbackDecision::MissingCode
    );
    assert_eq!(
        parse_loopback_callback(
            format!("GET /callback?state={state}&error=access_denied HTTP/1.1\r\n\r\n").as_bytes(),
            &state
        ),
        LoopbackDecision::Denied
    );
    assert_eq!(
        parse_loopback_callback(
            format!("GET /callback?state={state}&error=device_limit HTTP/1.1\r\n\r\n").as_bytes(),
            &state
        ),
        LoopbackDecision::DeviceLimit
    );
    assert_eq!(
        parse_loopback_callback(
            format!("GET /callback?state={state}&code=auth-code-123 HTTP/1.1\r\n\r\n").as_bytes(),
            &state
        ),
        LoopbackDecision::Code("auth-code-123".to_owned())
    );
}

#[test]
fn persist_new_sign_in_seals_token_populates_limits_and_respects_cancel() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("Oinas");
    fs::create_dir(&profile).unwrap();
    let cipher = TestXorCipher::enabled();
    let me = json!({
        "account": {
            "id": "acct-new-1",
            "email": "new@example.test",
            "name": "Ada",
            "avatarUrl": null,
        },
        "subscription": { "status": "active" },
        "plan": { "id": "pro", "name": "Pro", "maxDevices": 5, "storageBytes": 1048576 },
        "usage": { "devices": 2, "storageBytes": 2048 },
        "points": { "balance": 150 },
    });

    assert_eq!(
        parse_me_limits(&me),
        AccountLimits {
            plan_name: Some("Pro".to_owned()),
            max_devices: Some(5),
            max_storage_bytes: Some(1_048_576),
            devices: Some(2),
            storage_bytes: Some(2048),
            points: Some(150),
        }
    );

    // Cancelled sign-in never writes account.json to disk.
    let cancelled = AtomicBool::new(true);
    let tokens_cancelled = ParsedTokenResponse {
        access_token: SecretBytes::new(b"access-1".to_vec()),
        refresh_token: SecretBytes::new(b"refresh-1".to_vec()),
        expires_at: 2_000_000_000_000,
    };
    assert!(persist_new_sign_in(&profile, &me, tokens_cancelled, &cipher, &cancelled).is_err());
    assert!(!account_file(&profile).exists());

    // Active sign-in seals refresh token, writes account.json, and caches limits.
    let active = AtomicBool::new(false);
    let tokens = ParsedTokenResponse {
        access_token: SecretBytes::new(b"access-2".to_vec()),
        refresh_token: SecretBytes::new(b"refresh-2".to_vec()),
        expires_at: 2_000_000_000_000,
    };
    assert!(
        persist_new_sign_in(&profile, &me, tokens, &cipher, &active).is_ok(),
        "active sign-in must persist the sealed account"
    );
    let AccountLoadState::SignedIn(stored) = read_account_state(&profile) else {
        panic!("expected signed-in account");
    };
    assert_eq!(stored.profile.id, "acct-new-1");
    assert!(stored.encrypted);
    assert_eq!(
        open_account_token(&stored, &cipher)
            .unwrap()
            .as_str()
            .unwrap(),
        "refresh-2"
    );
    let cached_points = with_profile_state(&profile, |st| {
        st.limits.as_ref().and_then(|(_, l)| l.points)
    });
    assert_eq!(cached_points, Some(150));
}
