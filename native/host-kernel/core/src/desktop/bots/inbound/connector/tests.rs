use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{Notify, mpsc, watch};
use tokio::time::timeout;
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{
    Request as WsRequest, Response as WsResponse,
};

use crate::desktop::account::vault::SecretBytes;

use super::{
    ConnectorConfig, ConnectorError, ConnectorSnapshot, ConnectorState, ConnectorTarget,
    WebhookConnector, validate_target, validate_target_parts, webhooks_frame,
};

const ENTRY_A: &str = "Aaaaaaaaaaaaaaaaaaaa1";
const ENTRY_B: &str = "Bbbbbbbbbbbbbbbbbbbb2";
const HOST_ID: &str = "wh-0123456789abcdef0123456789abcdef";
const TEST_TOKEN: &str = "tok_synthetic_canary_only_0123456789";

fn secret(s: &str) -> SecretBytes {
    SecretBytes::new(s.as_bytes().to_vec())
}

fn fast_loopback_config() -> ConnectorConfig {
    ConnectorConfig {
        ping_interval: Duration::from_millis(80),
        initial_backoff: Duration::from_millis(40),
        max_backoff: Duration::from_millis(160),
        handshake_timeout: Duration::from_secs(2),
        welcome_timeout: Duration::from_millis(200),
        send_timeout: Duration::from_secs(2),
        handler_timeout: Duration::from_millis(250),
        idle_timeout: None,
        max_in_flight: 4,
        check_env_proxy: true,
        allow_insecure_loopback: true,
    }
}

fn target_for(url: &str, token: &str, entries: &[&str]) -> ConnectorTarget {
    ConnectorTarget::new(
        url,
        secret(token),
        HOST_ID,
        entries.iter().map(|s| (*s).to_owned()).collect(),
    )
}

fn webhook_frame(delivery_id: &str, entry_id: &str, body: &[u8]) -> String {
    json!({
        "type": "webhook",
        "deliveryId": delivery_id,
        "entryId": entry_id,
        "method": "POST",
        "headers": { "content-type": "application/json" },
        "bodyBase64": STANDARD.encode(body),
        "receivedAt": 1_800_000_000_000i64
    })
    .to_string()
}

fn ack_json(delivery_id: &str, status: &str) -> String {
    json!({
        "type": "webhook_ack",
        "deliveryId": delivery_id,
        "status": status,
    })
    .to_string()
}

async fn wait_for_snapshot<F>(
    watch: &mut watch::Receiver<ConnectorSnapshot>,
    limit: Duration,
    mut pred: F,
) -> ConnectorSnapshot
where
    F: FnMut(&ConnectorSnapshot) -> bool,
{
    let check = async {
        loop {
            let cur = watch.borrow_and_update().clone();
            if pred(&cur) {
                return cur;
            }
            watch.changed().await.expect("status channel open");
        }
    };
    timeout(limit, check)
        .await
        .expect("timed out waiting for connector snapshot")
}

async fn shutdown_connector(connector: WebhookConnector) {
    tokio::task::spawn_blocking(move || connector.shutdown())
        .await
        .expect("join connector shutdown");
}

async fn next_text_json<S>(ws: &mut S, limit: Duration) -> Value
where
    S: StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let item = timeout(limit, ws.next())
        .await
        .expect("timed out reading server frame")
        .expect("stream ended before frame")
        .expect("ws frame error");
    match item {
        Message::Text(text) => serde_json::from_str(text.as_str()).expect("json text frame"),
        other => panic!("expected text frame, got {other:?}"),
    }
}

#[test]
fn validation_enforces_wss_rejects_pins_proxies_and_redacts_secrets() {
    let default_cfg = ConnectorConfig::default();

    // Valid official HTTPS and WSS endpoints normalize cleanly to /v1/host?hostId=...
    for (raw, expected) in [
        (
            "https://connectors.example.test",
            format!("wss://connectors.example.test/v1/host?hostId={HOST_ID}"),
        ),
        (
            "https://connectors.example.test/",
            format!("wss://connectors.example.test/v1/host?hostId={HOST_ID}"),
        ),
        (
            "https://connectors.example.test/prefix/",
            format!("wss://connectors.example.test/prefix/v1/host?hostId={HOST_ID}"),
        ),
        (
            "wss://connectors.example.test:8443",
            format!("wss://connectors.example.test:8443/v1/host?hostId={HOST_ID}"),
        ),
    ] {
        let target = target_for(raw, TEST_TOKEN, &[ENTRY_A, ENTRY_A, ENTRY_B]);
        let mut cfg = default_cfg.clone();
        cfg.check_env_proxy = false;
        let built = validate_target(&target, &cfg).expect("valid official url");
        assert_eq!(built, expected);
        let validated = validate_target_parts(&target, &cfg, |_| None).unwrap();
        assert!(validated.tls.is_some());
    }

    // Default production config rejects plaintext ws/http even on literal loopback.
    for raw in [
        "http://127.0.0.1:8080",
        "ws://127.0.0.1:8080",
        "ws://[::1]:8080",
        "http://connectors.example.test",
        "ws://connectors.example.test",
        "ftp://connectors.example.test",
    ] {
        let target = target_for(raw, TEST_TOKEN, &[ENTRY_A]);
        assert_eq!(
            validate_target(&target, &default_cfg),
            Err(ConnectorError::UnsupportedScheme),
            "expected UnsupportedScheme for {raw}"
        );
    }

    // Loopback test mode permits only literal loopback IPs, never hostnames or public IPs.
    let loopback_cfg = fast_loopback_config();
    assert!(
        validate_target(
            &target_for("ws://127.0.0.1:9000", TEST_TOKEN, &[ENTRY_A]),
            &loopback_cfg
        )
        .is_ok()
    );
    assert!(
        validate_target(
            &target_for("http://127.0.0.1:9000", TEST_TOKEN, &[ENTRY_A]),
            &loopback_cfg
        )
        .is_ok()
    );
    assert!(
        validate_target(
            &target_for("ws://[::1]:9000", TEST_TOKEN, &[ENTRY_A]),
            &loopback_cfg
        )
        .is_ok()
    );
    for bad in [
        "ws://localhost:9000",
        "http://localhost:9000",
        "ws://0.0.0.0:9000",
        "ws://connectors.example.test:9000",
    ] {
        assert_eq!(
            validate_target(&target_for(bad, TEST_TOKEN, &[ENTRY_A]), &loopback_cfg),
            Err(ConnectorError::UnsupportedScheme),
            "loopback mode must reject {bad}"
        );
    }

    // Malformed URLs (userinfo, query, fragment, whitespace, backslash) are rejected.
    for bad in [
        "",
        "https://user:pass@connectors.example.test",
        "https://connectors.example.test?extra=1",
        "https://connectors.example.test#frag",
        "https://connectors.example.test\\evil",
        " https://connectors.example.test",
    ] {
        let target = target_for(bad, TEST_TOKEN, &[ENTRY_A]);
        let mut cfg = default_cfg.clone();
        cfg.check_env_proxy = false;
        assert_eq!(
            validate_target(&target, &cfg),
            Err(ConnectorError::InvalidUrl),
            "expected InvalidUrl for {bad:?}"
        );
    }

    // Unsupported TLS pin and explicit proxy fail closed before any side effects.
    let pinned = target_for("https://connectors.example.test", TEST_TOKEN, &[ENTRY_A])
        .with_tls_pin(Some("spki-pin-canary".into()));
    assert_eq!(
        WebhookConnector::start_with_target(default_cfg.clone(), pinned, |_| async {
            String::new()
        })
        .unwrap_err(),
        ConnectorError::UnsupportedTlsPin
    );

    let proxied = target_for("https://connectors.example.test", TEST_TOKEN, &[ENTRY_A])
        .with_proxy(Some("http://proxyuser:proxypass@127.0.0.1:7890".into()));
    let proxy_debug = format!("{proxied:?}");
    assert!(!proxy_debug.contains(TEST_TOKEN));
    assert!(!proxy_debug.contains("proxypass"));
    assert!(!proxy_debug.contains("proxyuser"));
    assert_eq!(
        WebhookConnector::start_with_target(default_cfg.clone(), proxied, |_| async {
            String::new()
        })
        .unwrap_err(),
        ConnectorError::UnsupportedProxy
    );

    // Environment proxy check rejects non-loopback targets unless matched by NO_PROXY.
    let official = target_for("https://connectors.example.test", TEST_TOKEN, &[ENTRY_A]);
    assert_eq!(
        validate_target_parts(&official, &default_cfg, |k| match k {
            "HTTPS_PROXY" => Some("http://corp-proxy.invalid:8080".into()),
            _ => None,
        })
        .err(),
        Some(ConnectorError::UnsupportedProxy)
    );
    assert_eq!(
        validate_target_parts(&official, &default_cfg, |k| match k {
            "all_proxy" => Some("socks5://127.0.0.1:1080".into()),
            _ => None,
        })
        .err(),
        Some(ConnectorError::UnsupportedProxy)
    );
    assert!(
        validate_target_parts(&official, &default_cfg, |k| match k {
            "HTTPS_PROXY" => Some("http://corp-proxy.invalid:8080".into()),
            "NO_PROXY" => Some(".example.test,localhost".into()),
            _ => None,
        })
        .is_ok()
    );
    assert!(
        validate_target_parts(&official, &default_cfg, |k| match k {
            "WSS_PROXY" => Some("http://corp-proxy.invalid:8080".into()),
            "no_proxy" => Some("*".into()),
            _ => None,
        })
        .is_ok()
    );

    // Invalid token, host_id, and entry_id fail closed.
    assert_eq!(
        validate_target(
            &target_for("https://connectors.example.test", "", &[ENTRY_A]),
            &loopback_cfg
        ),
        Err(ConnectorError::InvalidToken)
    );
    assert_eq!(
        validate_target(
            &target_for(
                "https://connectors.example.test",
                "bad\r\ntoken",
                &[ENTRY_A]
            ),
            &loopback_cfg
        ),
        Err(ConnectorError::InvalidToken)
    );
    let mut bad_host = target_for("https://connectors.example.test", TEST_TOKEN, &[ENTRY_A]);
    bad_host.host_id = "bad host id".into();
    assert_eq!(
        validate_target(&bad_host, &loopback_cfg),
        Err(ConnectorError::InvalidHostId)
    );
    assert_eq!(
        validate_target(
            &target_for("https://connectors.example.test", TEST_TOKEN, &["short"]),
            &loopback_cfg
        ),
        Err(ConnectorError::InvalidEntryId)
    );

    // Wire encoding helper matches webhooks.ts schema.
    assert_eq!(
        serde_json::from_str::<Value>(&webhooks_frame(&[ENTRY_A.into()])).unwrap(),
        json!({ "type": "webhooks", "entryIds": [ENTRY_A] })
    );
}

#[tokio::test(flavor = "current_thread")]
async fn loopback_lifecycle_welcome_register_dedup_unregister_and_signout() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let base_url = format!("http://127.0.0.1:{}", addr.port());

    let (conn_tx, mut conn_rx) = mpsc::unbounded_channel();
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let mut req_uri = String::new();
            let mut req_auth = String::new();
            let ws = accept_hdr_async(stream, |req: &WsRequest, resp: WsResponse| {
                req_uri = req.uri().to_string();
                req_auth = req
                    .headers()
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_owned();
                Ok(resp)
            })
            .await
            .expect("accept ws");
            let _ = conn_tx.send((req_uri, req_auth, ws));
        }
    });

    // Starting with empty entry_ids stays idle and does not open a socket.
    let connector = WebhookConnector::start_with_target(
        fast_loopback_config(),
        target_for(&base_url, TEST_TOKEN, &[]),
        |req| async move { ack_json(req.delivery_id(), "accepted") },
    )
    .expect("start connector");
    let mut watch = connector.status_watch();
    assert_eq!(connector.snapshot().state, ConnectorState::Idle);
    assert!(!connector.has_active_connection());
    assert!(
        timeout(Duration::from_millis(80), conn_rx.recv())
            .await
            .is_err()
    );

    // Supplying an entry connects with hostId query and Bearer auth header.
    connector
        .sync(Some(target_for(&base_url, TEST_TOKEN, &[ENTRY_A])))
        .expect("sync entry A");
    let (uri, auth, mut ws1) = timeout(Duration::from_secs(2), conn_rx.recv())
        .await
        .expect("conn1 timeout")
        .expect("conn1");
    assert_eq!(uri, format!("/v1/host?hostId={HOST_ID}"));
    assert_eq!(auth, format!("Bearer {TEST_TOKEN}"));

    // Server sends welcome -> client responds with hello + webhooks.
    ws1.send(Message::text(
        json!({"type": "welcome", "hostId": HOST_ID, "connectedAt": 1}).to_string(),
    ))
    .await
    .expect("send welcome");

    let hello = next_text_json(&mut ws1, Duration::from_secs(2)).await;
    assert_eq!(
        hello,
        json!({"type": "hello", "hostId": HOST_ID, "bots": []})
    );
    let reg1 = next_text_json(&mut ws1, Duration::from_secs(2)).await;
    assert_eq!(reg1, json!({"type": "webhooks", "entryIds": [ENTRY_A]}));

    // Server sends webhooks_result -> snapshot records registered and taken counts.
    ws1.send(Message::text(
        json!({"type": "webhooks_result", "entryIds": [ENTRY_A], "taken": [ENTRY_B]}).to_string(),
    ))
    .await
    .expect("send webhooks_result");
    let snap = wait_for_snapshot(&mut watch, Duration::from_secs(2), |s| {
        s.state == ConnectorState::Welcomed && s.registered_count == 1 && s.taken_count == 1
    })
    .await;
    assert_eq!(snap.welcomes, 1);

    // Syncing identical entries does not emit a duplicate webhooks frame; changing entries does.
    connector
        .sync(Some(target_for(&base_url, TEST_TOKEN, &[ENTRY_A])))
        .expect("sync same");
    connector
        .update_entries(vec![ENTRY_A.into(), ENTRY_B.into()])
        .expect("update A+B");
    let mut got_ab = false;
    for _ in 0..5 {
        let frame = next_text_json(&mut ws1, Duration::from_secs(2)).await;
        if frame["type"] == "ping" {
            continue;
        }
        assert_eq!(
            frame,
            json!({"type": "webhooks", "entryIds": [ENTRY_A, ENTRY_B]})
        );
        got_ab = true;
        break;
    }
    assert!(got_ab, "expected updated webhooks registration frame");

    // Removing the last entry sends webhooks: [] first, then closes cleanly with code 1000.
    connector.update_entries(vec![]).expect("clear entries");
    let mut saw_empty_reg = false;
    let mut saw_close_1000 = false;
    for _ in 0..6 {
        match timeout(Duration::from_secs(2), ws1.next())
            .await
            .expect("read close")
        {
            Some(Ok(Message::Text(t))) => {
                let v: Value = serde_json::from_str(t.as_str()).unwrap();
                if v["type"] == "ping" {
                    continue;
                }
                assert_eq!(v, json!({"type": "webhooks", "entryIds": []}));
                saw_empty_reg = true;
            }
            Some(Ok(Message::Close(frame))) => {
                assert_eq!(
                    frame.map(|f| u16::from(f.code)),
                    Some(1000),
                    "expected normal close code 1000"
                );
                saw_close_1000 = true;
                break;
            }
            None => break,
            _ => {}
        }
    }
    assert!(saw_empty_reg, "expected webhooks: [] before close");
    assert!(saw_close_1000, "expected close 1000");
    wait_for_snapshot(&mut watch, Duration::from_secs(2), |s| {
        s.state == ConnectorState::Idle
    })
    .await;

    // Reconnect under a refreshed token, then sign out via clear() without unregistering.
    let token2 = "tok_refreshed_canary_9876543210";
    connector
        .sync(Some(target_for(&base_url, token2, &[ENTRY_A])))
        .expect("sync token2");
    let (_uri2, auth2, mut ws2) = timeout(Duration::from_secs(2), conn_rx.recv())
        .await
        .expect("conn2 timeout")
        .expect("conn2");
    assert_eq!(auth2, format!("Bearer {token2}"));
    ws2.send(Message::text(json!({"type": "welcome"}).to_string()))
        .await
        .expect("welcome 2");
    let _ = next_text_json(&mut ws2, Duration::from_secs(2)).await;
    let _ = next_text_json(&mut ws2, Duration::from_secs(2)).await;

    connector.clear().expect("clear route");
    loop {
        match timeout(Duration::from_secs(2), ws2.next())
            .await
            .expect("signout read")
        {
            Some(Ok(Message::Text(t))) => {
                let v: Value = serde_json::from_str(t.as_str()).unwrap();
                assert_ne!(v["type"], "webhooks", "sign-out must not send webhooks: []");
            }
            Some(Ok(Message::Close(_))) | None => break,
            _ => {}
        }
    }
    wait_for_snapshot(&mut watch, Duration::from_secs(2), |s| {
        s.state == ConnectorState::Idle
    })
    .await;

    shutdown_connector(connector).await;
    server.abort();
}

#[tokio::test(flavor = "current_thread")]
async fn loopback_ping_welcome_timeout_and_redirect_rejection() {
    // 1. Redirect test: first server replies 302 pointing to a second listener; second must never be touched.
    let redirect_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind redir");
    let redirect_port = redirect_listener.local_addr().unwrap().port();
    let decoy_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind decoy");
    let decoy_port = decoy_listener.local_addr().unwrap().port();
    let decoy_touched = Arc::new(AtomicBool::new(false));
    let decoy_flag = decoy_touched.clone();

    let decoy_task = tokio::spawn(async move {
        if decoy_listener.accept().await.is_ok() {
            decoy_flag.store(true, Ordering::SeqCst);
        }
    });
    let redir_task = tokio::spawn(async move {
        if let Ok((mut stream, _)) = redirect_listener.accept().await {
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf).await;
            let resp = format!(
                "HTTP/1.1 302 Found\r\nLocation: ws://127.0.0.1:{decoy_port}/v1/host\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });

    let mut cfg = fast_loopback_config();
    cfg.initial_backoff = Duration::from_secs(5);
    cfg.max_backoff = Duration::from_secs(5);
    let redir_connector = WebhookConnector::start_with_target(
        cfg,
        target_for(
            &format!("ws://127.0.0.1:{redirect_port}"),
            TEST_TOKEN,
            &[ENTRY_A],
        ),
        |req| async move { ack_json(req.delivery_id(), "accepted") },
    )
    .expect("start redirect connector");
    let mut redir_watch = redir_connector.status_watch();
    let snap = wait_for_snapshot(&mut redir_watch, Duration::from_secs(2), |s| {
        s.last_error == Some(ConnectorError::RedirectRejected(302))
    })
    .await;
    assert_eq!(snap.last_error, Some(ConnectorError::RedirectRejected(302)));
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(
        !decoy_touched.load(Ordering::SeqCst),
        "connector must never follow redirect location"
    );
    shutdown_connector(redir_connector).await;
    redir_task.abort();
    decoy_task.abort();

    // 2. Welcome timeout + reconnect + periodic ping test.
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind ping");
    let port = listener.local_addr().unwrap().port();
    let (ping_tx, mut ping_rx) = mpsc::unbounded_channel();

    let server = tokio::spawn(async move {
        // First connection: never sends welcome -> triggers WelcomeTimeout.
        let (stream1, _) = listener.accept().await.expect("accept 1");
        let mut ws1 = tokio_tungstenite::accept_async(stream1)
            .await
            .expect("ws 1");
        while let Some(Ok(msg)) = ws1.next().await {
            if matches!(msg, Message::Close(_)) {
                break;
            }
        }

        // Second connection: sends welcome, then observes hello, webhooks, and periodic ping.
        let (stream2, _) = listener.accept().await.expect("accept 2");
        let mut ws2 = tokio_tungstenite::accept_async(stream2)
            .await
            .expect("ws 2");
        ws2.send(Message::text(json!({"type": "welcome"}).to_string()))
            .await
            .expect("welcome");
        while let Some(Ok(msg)) = ws2.next().await {
            if let Message::Text(text) = msg {
                let v: Value = serde_json::from_str(text.as_str()).unwrap();
                let _ = ping_tx.send(v);
            }
        }
    });

    let mut cfg2 = fast_loopback_config();
    cfg2.welcome_timeout = Duration::from_millis(120);
    cfg2.ping_interval = Duration::from_millis(60);
    let connector = WebhookConnector::start_with_target(
        cfg2,
        target_for(&format!("ws://127.0.0.1:{port}"), TEST_TOKEN, &[ENTRY_A]),
        |req| async move { ack_json(req.delivery_id(), "accepted") },
    )
    .expect("start ping connector");
    let mut watch = connector.status_watch();

    wait_for_snapshot(&mut watch, Duration::from_secs(2), |s| {
        s.last_error == Some(ConnectorError::WelcomeTimeout)
    })
    .await;
    wait_for_snapshot(&mut watch, Duration::from_secs(2), |s| {
        s.state == ConnectorState::Welcomed && s.welcomes == 1
    })
    .await;

    let mut saw_ping = false;
    for _ in 0..5 {
        let frame = timeout(Duration::from_secs(2), ping_rx.recv())
            .await
            .expect("frame timeout")
            .expect("frame");
        if frame == json!({"type": "ping"}) {
            saw_ping = true;
            break;
        }
    }
    assert!(saw_ping, "expected periodic ping frame after welcome");

    shutdown_connector(connector).await;
    server.abort();
}

#[tokio::test(flavor = "current_thread")]
async fn loopback_bounded_overload_timeout_and_malformed_frames() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().unwrap().port();
    let release_first = Arc::new(Notify::new());
    let release_first_cb = release_first.clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_cb = calls.clone();

    let mut cfg = fast_loopback_config();
    cfg.max_in_flight = 1;
    cfg.handler_timeout = Duration::from_millis(120);
    cfg.ping_interval = Duration::from_secs(10);

    let connector = WebhookConnector::start_with_target(
        cfg,
        target_for(&format!("ws://127.0.0.1:{port}"), TEST_TOKEN, &[ENTRY_A]),
        move |req| {
            let release = release_first_cb.clone();
            let calls = calls_cb.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                match req.delivery_id() {
                    "wh_hold1" => {
                        release.notified().await;
                        ack_json(req.delivery_id(), "accepted")
                    }
                    "wh_hang1" => {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        ack_json(req.delivery_id(), "accepted")
                    }
                    id => ack_json(id, "accepted"),
                }
            }
        },
    )
    .expect("start connector");

    let (stream, _) = timeout(Duration::from_secs(2), listener.accept())
        .await
        .expect("accept timeout")
        .expect("accept");
    let mut ws = tokio_tungstenite::accept_async(stream).await.expect("ws");

    // A webhook sent before welcome is ignored.
    ws.send(Message::text(webhook_frame(
        "wh_prewelcome",
        ENTRY_A,
        b"{}",
    )))
    .await
    .unwrap();

    ws.send(Message::text(json!({"type": "welcome"}).to_string()))
        .await
        .unwrap();
    let _ = next_text_json(&mut ws, Duration::from_secs(2)).await; // hello
    let _ = next_text_json(&mut ws, Duration::from_secs(2)).await; // webhooks

    // Malformed frames are ignored without disconnecting.
    ws.send(Message::text("not-json")).await.unwrap();
    ws.send(Message::text(
        json!({"type": "webhook", "deliveryId": "bad", "entryId": ENTRY_A}).to_string(),
    ))
    .await
    .unwrap();

    // Delivery 1 occupies the single in-flight slot; delivery 2 immediately receives rate_limited.
    ws.send(Message::text(webhook_frame(
        "wh_hold1",
        ENTRY_A,
        b"{\"n\":1}",
    )))
    .await
    .unwrap();
    let mut watch = connector.status_watch();
    wait_for_snapshot(&mut watch, Duration::from_secs(2), |s| s.in_flight == 1).await;

    ws.send(Message::text(webhook_frame(
        "wh_over1",
        ENTRY_A,
        b"{\"n\":2}",
    )))
    .await
    .unwrap();
    let over_ack = next_text_json(&mut ws, Duration::from_secs(2)).await;
    assert_eq!(
        over_ack,
        json!({"type": "webhook_ack", "deliveryId": "wh_over1", "status": "rate_limited"})
    );

    release_first.notify_one();
    let hold_ack = next_text_json(&mut ws, Duration::from_secs(2)).await;
    assert_eq!(
        hold_ack,
        json!({"type": "webhook_ack", "deliveryId": "wh_hold1", "status": "accepted"})
    );

    // A hanging handler times out cleanly, emits rejected ack, and frees the slot for the next delivery.
    ws.send(Message::text(webhook_frame("wh_hang1", ENTRY_A, b"{}")))
        .await
        .unwrap();
    let hang_ack = next_text_json(&mut ws, Duration::from_secs(2)).await;
    assert_eq!(hang_ack["type"], "webhook_ack");
    assert_eq!(hang_ack["deliveryId"], "wh_hang1");
    assert_eq!(hang_ack["status"], "rejected");

    ws.send(Message::text(webhook_frame("wh_after1", ENTRY_A, b"{}")))
        .await
        .unwrap();
    let after_ack = next_text_json(&mut ws, Duration::from_secs(2)).await;
    assert_eq!(
        after_ack,
        json!({"type": "webhook_ack", "deliveryId": "wh_after1", "status": "accepted"})
    );

    assert_eq!(calls.load(Ordering::SeqCst), 3);
    let snap = connector.snapshot();
    assert_eq!(snap.overloaded_count, 1);
    assert_eq!(snap.timed_out_count, 1);

    shutdown_connector(connector).await;
}

#[tokio::test(flavor = "current_thread")]
async fn loopback_epoch_isolation_reconnect_and_prompt_joined_shutdown() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().unwrap().port();
    let release_stale = Arc::new(Notify::new());
    let release_stale_cb = release_stale.clone();

    let mut cfg = fast_loopback_config();
    cfg.ping_interval = Duration::from_secs(10);
    cfg.handler_timeout = Duration::from_secs(5);
    cfg.initial_backoff = Duration::from_millis(30);

    let connector = WebhookConnector::start_with_target(
        cfg,
        target_for(&format!("ws://127.0.0.1:{port}"), TEST_TOKEN, &[ENTRY_A]),
        move |req| {
            let release = release_stale_cb.clone();
            async move {
                match req.delivery_id() {
                    "wh_stale1" => {
                        release.notified().await;
                        ack_json("wh_stale1", "accepted")
                    }
                    "wh_blockforever" => {
                        std::future::pending::<()>().await;
                        unreachable!()
                    }
                    id => ack_json(id, "accepted"),
                }
            }
        },
    )
    .expect("start connector");
    let mut watch = connector.status_watch();

    // Connection 1: start a slow delivery, then drop the socket abruptly.
    let (stream1, _) = timeout(Duration::from_secs(2), listener.accept())
        .await
        .expect("accept 1")
        .expect("s1");
    let mut ws1 = tokio_tungstenite::accept_async(stream1).await.expect("ws1");
    ws1.send(Message::text(json!({"type": "welcome"}).to_string()))
        .await
        .unwrap();
    let _ = next_text_json(&mut ws1, Duration::from_secs(2)).await;
    let _ = next_text_json(&mut ws1, Duration::from_secs(2)).await;

    ws1.send(Message::text(webhook_frame("wh_stale1", ENTRY_A, b"{}")))
        .await
        .unwrap();
    wait_for_snapshot(&mut watch, Duration::from_secs(2), |s| s.in_flight == 1).await;
    drop(ws1);

    // Connection 2 reconnects via backoff and welcomes.
    let (stream2, _) = timeout(Duration::from_secs(2), listener.accept())
        .await
        .expect("accept 2")
        .expect("s2");
    let mut ws2 = tokio_tungstenite::accept_async(stream2).await.expect("ws2");
    ws2.send(Message::text(json!({"type": "welcome"}).to_string()))
        .await
        .unwrap();
    let hello2 = next_text_json(&mut ws2, Duration::from_secs(2)).await;
    assert_eq!(hello2["type"], "hello");
    let reg2 = next_text_json(&mut ws2, Duration::from_secs(2)).await;
    assert_eq!(reg2, json!({"type": "webhooks", "entryIds": [ENTRY_A]}));

    // Unblock stale epoch-1 callback, then send fresh epoch-2 delivery.
    // Connection 2 must receive only wh_fresh2, never wh_stale1.
    release_stale.notify_one();
    tokio::time::sleep(Duration::from_millis(40)).await;
    ws2.send(Message::text(webhook_frame("wh_fresh2", ENTRY_A, b"{}")))
        .await
        .unwrap();
    let ack2 = next_text_json(&mut ws2, Duration::from_secs(2)).await;
    assert_eq!(
        ack2,
        json!({"type": "webhook_ack", "deliveryId": "wh_fresh2", "status": "accepted"})
    );

    // Start a never-completing delivery, then ensure joined shutdown aborts it promptly.
    ws2.send(Message::text(webhook_frame(
        "wh_blockforever",
        ENTRY_A,
        b"{}",
    )))
    .await
    .unwrap();
    wait_for_snapshot(&mut watch, Duration::from_secs(2), |s| s.in_flight == 1).await;

    let started = Instant::now();
    shutdown_connector(connector).await;
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "shutdown should abort pending handlers promptly instead of waiting for handler_timeout"
    );
}
