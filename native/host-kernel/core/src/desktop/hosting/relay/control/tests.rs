use super::*;
#[cfg(windows)]
use base64::engine::general_purpose::STANDARD;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_tungstenite::{
    accept_async, accept_hdr_async,
    tungstenite::{handshake::server::Request, protocol::CloseFrame},
};

fn vectors() -> Value {
    serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../src/shared/remote/relay-vectors.json"
    )))
    .unwrap()
}

fn fixture() -> Identity {
    let seed = URL_SAFE_NO_PAD
        .decode(vectors()["key"]["seed"].as_str().unwrap())
        .unwrap();
    Identity::from_seed(&seed).unwrap()
}

fn credential(token: &str) -> Arc<SecretBytes> {
    Arc::new(SecretBytes::new(token.as_bytes().to_vec()))
}

#[test]
fn relay_key_and_challenge_match_shared_protocol_vectors() {
    let v = vectors();
    let identity = fixture();
    assert_eq!(identity.id, v["key"]["id"]);
    let answer = identity.sign_in(
        v["signIn"]["origin"].as_str().unwrap(),
        v["signIn"]["nonce"].as_str().unwrap(),
        "test-only",
    );
    let sent: Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(sent["publicKey"], v["key"]["publicKey"]);
    assert_eq!(sent["signature"], v["signIn"]["signature"]);
    assert_eq!(sent["type"], "sign-in");
    assert_eq!(sent["token"], "test-only");
    for (code, expected) in v["closes"].as_object().unwrap() {
        assert_eq!(refusal(code.parse().unwrap()), expected);
    }
}

#[cfg(windows)]
#[test]
fn relay_identity_survives_restart_and_fails_closed_on_unreadable_files() {
    let temp = tempfile::tempdir().unwrap();
    let id = identity(temp.path()).unwrap();
    let path = temp.path().join("remote/relay-key.json");
    let bytes = std::fs::read(&path).unwrap();
    let stored: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(stored["encrypted"], true);
    assert_eq!(stored["plainText"], false);
    assert_eq!(identity(temp.path()).unwrap().id_bytes, id.id_bytes);
    for rejected in [
        json!({"version":2}),
        json!({"version":1,"encrypted":true,"plainText":false,"privateKey":"AQID"}),
        json!({"version":1,"encrypted":false,"plainText":true,"privateKey":STANDARD.encode([3;32])}),
    ] {
        let bad = rejected.to_string();
        std::fs::write(&path, &bad).unwrap();
        assert!(identity(temp.path()).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), bad);
    }
}

#[tokio::test]
async fn authenticates_before_ready_then_probes_and_passes_binary_socket() {
    timeout(Duration::from_secs(5), async {
        let v = vectors();
        let id = fixture();
        let origin = v["signIn"]["origin"].as_str().unwrap();
        let nonce = &v["signIn"]["nonce"];
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/v1/hosts/{}", listener.local_addr().unwrap(), id.id);
        let (tx, mut rx) = mpsc::channel(4);
        let (probe, measures) = watch::channel(0);
        let (renew, tokens) = watch::channel(credential("test-only"));
        let remote = async {
            let mut ws = accept_async(listener.accept().await.unwrap().0)
                .await
                .unwrap();
            ws.send(Message::text(
                json!({"type":"challenge","nonce":nonce}).to_string(),
            ))
            .await
            .unwrap();
            let sign_in: Value =
                serde_json::from_str(&ws.next().await.unwrap().unwrap().into_text().unwrap())
                    .unwrap();
            assert_eq!(sign_in["signature"], v["signIn"]["signature"]);
            assert_eq!(sign_in["token"], "test-only");
            assert!(rx.try_recv().is_err());
            renew.send(credential("during-handshake")).unwrap();
            ws.send(Message::text(r#"{"type":"ready"}"#)).await.unwrap();
            assert!(matches!(rx.recv().await, Some(Event::Ready)));
            let update: Value =
                serde_json::from_str(&ws.next().await.unwrap().unwrap().into_text().unwrap())
                    .unwrap();
            assert_eq!(update, json!({"type":"token","token":"during-handshake"}));
            for round in 0..2 {
                if round == 1 {
                    probe.send(1).unwrap();
                }
                assert_eq!(ws.next().await.unwrap().unwrap(), Message::text("ping"));
                ws.send(Message::text("pong")).await.unwrap();
                assert!(matches!(rx.recv().await, Some(Event::Rtt(_))));
            }
            renew.send(credential("after-probe")).unwrap();
            let update: Value =
                serde_json::from_str(&ws.next().await.unwrap().unwrap().into_text().unwrap())
                    .unwrap();
            assert_eq!(update, json!({"type":"token","token":"after-probe"}));
            ws.send(Message::text(
                json!({"type":"incoming","token":nonce}).to_string(),
            ))
            .await
            .unwrap();
            let mut joined = accept_hdr_async(
                listener.accept().await.unwrap().0,
                |req: &Request, response| {
                    assert_eq!(req.uri().path(), v["paths"]["accept"]);
                    Ok(response)
                },
            )
            .await
            .unwrap();
            let Some(Event::Accepted(mut device)) = rx.recv().await else {
                panic!("missing device");
            };
            let binary = Message::binary(vec![1, 2, 3]);
            joined.send(binary.clone()).await.unwrap();
            assert_eq!(device.next().await.unwrap().unwrap(), binary);
            ws.close(Some(CloseFrame {
                code: 4401.into(),
                reason: "private details".into(),
            }))
            .await
            .unwrap();
            assert!(rx.recv().await.is_none());
        };
        let (result, ()) =
            tokio::join!(drive(origin, &url, None, &id, tokens, tx, measures), remote);
        assert_eq!(result, Err("unauthorized"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn rejects_early_ready_and_malformed_challenges_without_a_credential() {
    for message in [
        r#"{"type":"ready"}"#,
        r#"{"type":"challenge","nonce":"short"}"#,
        r#"{"type":"challenge","nonce":"1234567891234567/"}"#,
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/v1/hosts/test", listener.local_addr().unwrap());
        let (tx, mut rx) = mpsc::channel(1);
        let (_probe, measures) = watch::channel(0);
        let (_renew, tokens) = watch::channel(credential("test-only"));
        let id = fixture();
        let remote = async {
            let mut ws = accept_async(listener.accept().await.unwrap().0)
                .await
                .unwrap();
            ws.send(Message::text(message)).await.unwrap();
            assert!(!matches!(ws.next().await, Some(Ok(Message::Text(_)))));
        };
        let (result, ()) = tokio::join!(
            drive(
                "https://relay.kettu.sh",
                &url,
                None,
                &id,
                tokens,
                tx,
                measures
            ),
            remote
        );
        assert_eq!(result, Err("malformed"));
        assert!(rx.recv().await.is_none());
    }
}
