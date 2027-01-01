//! Focused unit tests for inbound native desktop Noise IK/IKpsk1 pairing,
//! host identity persistence, confirmation lifecycle, and authorization guards.

use std::fs;
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use tempfile::tempdir;

use crate::desktop::account::vault::CredentialCipher;
use crate::desktop::hosting::store::device_id_from_public_key;
use crate::transport::channel::{
    ChannelConfig, FramedChannel, HandshakeInitiator, InitiatorConfig, KEY_LEN, PSK_LEN, Psk,
    StaticKeypair,
};

use super::identity::load_or_create_host_identity_with_cipher;
use super::link::{encode_direct_pairing, pairing_verification_code};
use super::{Pairing, Peer};

const BASE_NOW_MS: i64 = 1_750_000_000_000;

struct SyntheticCipher {
    available: bool,
    plain_text: bool,
    fail_decrypt: bool,
    xor_mask: u8,
}

impl SyntheticCipher {
    fn encrypted() -> Self {
        Self {
            available: true,
            plain_text: false,
            fail_decrypt: false,
            xor_mask: 0x5a,
        }
    }

    fn unavailable() -> Self {
        Self {
            available: false,
            plain_text: true,
            fail_decrypt: true,
            xor_mask: 0,
        }
    }
}

impl CredentialCipher for SyntheticCipher {
    fn available(&self) -> bool {
        self.available
    }

    fn plain_text(&self) -> bool {
        self.plain_text
    }

    fn encrypt(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
        if !self.available {
            return Err("operation_restricted");
        }
        let mut out = b"SYNTH:".to_vec();
        out.extend(plaintext.iter().map(|b| b ^ self.xor_mask));
        Ok(out)
    }

    fn decrypt(&self, ciphertext: &[u8]) -> Result<Vec<u8>, &'static str> {
        if !self.available || self.fail_decrypt {
            return Err("request_failed");
        }
        let body = ciphertext.strip_prefix(b"SYNTH:").ok_or("request_failed")?;
        Ok(body.iter().map(|b| b ^ self.xor_mask).collect())
    }
}

fn new_test_pairing(
    profile: &Path,
    cipher: &dyn CredentialCipher,
) -> Result<Pairing, &'static str> {
    let loaded = load_or_create_host_identity_with_cipher(profile, cipher)?;
    let pairing = Pairing::from_loaded(profile, loaded);
    set_now(&pairing, BASE_NOW_MS);
    Ok(pairing)
}

fn set_now(pairing: &Pairing, now: i64) {
    *pairing.inner.now_override.lock().unwrap() = Some(now);
}

fn direct_listening_status() -> Value {
    json!({
        "state": "listening",
        "port": 51234,
        "addresses": [{ "host": "192.168.1.8", "port": 51234 }]
    })
}

fn write_account(profile: &Path, account_id: &str) {
    let remote = profile.join("remote");
    fs::create_dir_all(&remote).unwrap();
    fs::write(
        remote.join("account.json"),
        serde_json::to_string(&json!({
            "version": 1,
            "encrypted": true,
            "plainText": false,
            "token": "sealed-synthetic-token",
            "subscription": "pro",
            "profile": {
                "id": account_id,
                "email": "owner@example.invalid",
                "name": "Owner",
                "avatarUrl": null
            }
        }))
        .unwrap(),
    )
    .unwrap();
}

fn decode_pairing_secret_from_link(link: &str) -> ([u8; KEY_LEN], [u8; PSK_LEN]) {
    let fragment = link
        .strip_prefix("https://kettu.sh/pair#")
        .expect("expected kettu pairing link");
    let raw = URL_SAFE_NO_PAD
        .decode(fragment.as_bytes())
        .expect("valid base64url");
    assert!(raw.len() >= 1 + KEY_LEN + PSK_LEN);
    assert_eq!(raw[0], 1);
    let mut host_key = [0u8; KEY_LEN];
    let mut secret = [0u8; PSK_LEN];
    host_key.copy_from_slice(&raw[1..1 + KEY_LEN]);
    secret.copy_from_slice(&raw[1 + KEY_LEN..1 + KEY_LEN + PSK_LEN]);
    (host_key, secret)
}

fn make_pairing_hello(name: &str, account: Option<&str>, role: Option<&str>) -> Value {
    let mut obj = json!({
        "type": "hello",
        "protocol": { "min": 1, "max": 4 },
        "client": {
            "kind": "ios",
            "version": "1.0.0",
            "platform": "iOS 26.1"
        },
        "device": {
            "name": name,
            "model": "iPhone 17"
        },
        "features": ["browser", "image-refs", "response-stream"]
    });
    if let Some(acc) = account {
        obj["account"] = Value::String(acc.to_owned());
    }
    if let Some(r) = role {
        obj["role"] = Value::String(r.to_owned());
    }
    obj
}

fn make_known_hello(account: Option<&str>, role: Option<&str>) -> Value {
    let mut obj = json!({
        "type": "hello",
        "protocol": { "min": 1, "max": 4 },
        "client": {
            "kind": "ios",
            "version": "1.1.0",
            "platform": "iOS 26.2"
        },
        "features": ["browser", "image-refs"]
    });
    if let Some(acc) = account {
        obj["account"] = Value::String(acc.to_owned());
    }
    if let Some(r) = role {
        obj["role"] = Value::String(r.to_owned());
    }
    obj
}

fn complete_ikpsk1_handshake(
    pairing: &Pairing,
    client_key: &StaticKeypair,
    psk: &Psk,
) -> Result<(FramedChannel, super::Attempt, [u8; 32]), &'static str> {
    let mut initiator = HandshakeInitiator::new(InitiatorConfig::pairing(
        client_key,
        pairing.public_key(),
        psk,
    ))
    .expect("initiator");
    let msg1 = initiator.write_message_1(&[]).expect("msg1");
    let (msg2, responder_channel, attempt) = pairing.respond(&msg1)?;
    let (_, initiator_transport) = initiator.read_message_2(&msg2).expect("msg2");
    let hash = *initiator_transport.handshake_hash();
    assert_eq!(responder_channel.handshake_hash(), &hash);
    let _client_channel = FramedChannel::new(initiator_transport, ChannelConfig::default())
        .expect("client framed channel");
    Ok((responder_channel, attempt, hash))
}

fn complete_ik_handshake(
    pairing: &Pairing,
    client_key: &StaticKeypair,
) -> Result<(FramedChannel, super::Attempt), &'static str> {
    let mut initiator =
        HandshakeInitiator::new(InitiatorConfig::paired(client_key, pairing.public_key()))
            .expect("initiator");
    let msg1 = initiator.write_message_1(&[]).expect("msg1");
    let (msg2, responder_channel, attempt) = pairing.respond(&msg1)?;
    let (_, initiator_transport) = initiator.read_message_2(&msg2).expect("msg2");
    let _client_channel = FramedChannel::new(initiator_transport, ChannelConfig::default())
        .expect("client framed channel");
    Ok((responder_channel, attempt))
}

#[test]
fn identity_creation_gating_isolation_and_fail_closed() {
    let dir = tempdir().unwrap();
    let profile = dir.path().join("profile");
    fs::create_dir(&profile).unwrap();

    // Unavailable OS cipher refuses plaintext creation without creating remote/.
    assert_eq!(
        load_or_create_host_identity_with_cipher(&profile, &SyntheticCipher::unavailable()).err(),
        Some("operation_restricted")
    );
    assert!(!profile.join("remote").exists());

    // Device key is isolated from inbound remote/identity.json.
    let remote = profile.join("remote");
    fs::create_dir(&remote).unwrap();
    fs::write(remote.join("device-key.json"), b"not-host-identity").unwrap();

    let cipher = SyntheticCipher::encrypted();
    let first = load_or_create_host_identity_with_cipher(&profile, &cipher).expect("create");
    let second = load_or_create_host_identity_with_cipher(&profile, &cipher).expect("reload");
    assert_eq!(
        first.static_key.public_key(),
        second.static_key.public_key()
    );
    assert!(!first.plain_text);

    // Undecryptable identity fails closed without overwriting the file.
    let before_bytes = fs::read(remote.join("identity.json")).unwrap();
    let wrong_cipher = SyntheticCipher {
        available: true,
        plain_text: false,
        fail_decrypt: true,
        xor_mask: 0x5a,
    };
    assert_eq!(
        load_or_create_host_identity_with_cipher(&profile, &wrong_cipher).err(),
        Some("host_start_failed")
    );
    assert_eq!(
        fs::read(remote.join("identity.json")).unwrap(),
        before_bytes
    );

    // Missing identity with existing paired devices refuses generating a replacement key.
    let dir2 = tempdir().unwrap();
    let profile2 = dir2.path().join("profile2");
    fs::create_dir_all(profile2.join("remote")).unwrap();
    let dev_key = StaticKeypair::generate().unwrap();
    let dev_id = device_id_from_public_key(dev_key.public_key());
    fs::write(
        profile2.join("remote").join("devices.json"),
        serde_json::to_string(&json!({
            "version": 1,
            "devices": [{
                "id": dev_id,
                "publicKey": STANDARD.encode(dev_key.public_key()),
                "name": "Existing Phone",
                "kind": "ios",
                "platform": "iOS 26",
                "model": "iPhone 17",
                "addedAt": BASE_NOW_MS,
                "lastConnectedAt": null,
                "account": null
            }],
            "removed": []
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        load_or_create_host_identity_with_cipher(&profile2, &cipher).err(),
        Some("host_start_failed")
    );
    assert!(!profile2.join("remote").join("identity.json").exists());
}

#[test]
fn premium_pairing_encodes_group_flags_and_order_without_a_bare_ip() {
    let relay = super::Route {
        id: "eh7ddx5bksrgcytl7bkai36se4".into(),
        bytes: [7; 16],
        urls: vec![],
        groups: vec!["official"],
        priority: true,
    };
    let link = super::link::pairing_link(&[1; 32], &[2; 32], &[], Some(&relay)).unwrap();
    let bytes = URL_SAFE_NO_PAD
        .decode(link.split_once('#').unwrap().1)
        .unwrap();
    assert_eq!(bytes[0], 5);
    assert_eq!(&bytes[65..81], &relay.bytes);
    assert_eq!(&bytes[81..], &[3, 0, 0, 1, 0]);
}

#[test]
fn pairing_link_format_and_verification_code_are_interoperable() {
    let host_key: [u8; 32] = std::array::from_fn(|i| i as u8);
    let secret: [u8; 32] = std::array::from_fn(|i| (255 - i) as u8);
    let bare = encode_direct_pairing(&host_key, &secret, &[]).unwrap();
    // Version (1) + hostKey (32) + secret (32) = 65 bytes -> 87 base64url chars.
    assert_eq!(bare.len(), 87);

    let hash = [0x11u8; 32];
    let code = pairing_verification_code(&hash);
    assert_eq!(code.len(), 6);
    assert!(code.bytes().all(|b| b.is_ascii_digit()));
}

#[test]
fn full_pairing_confirmation_polling_and_subsequent_ik_auth() {
    let dir = tempdir().unwrap();
    let profile = dir.path().join("profile");
    fs::create_dir(&profile).unwrap();

    let cipher = SyntheticCipher::encrypted();
    let pairing = new_test_pairing(&profile, &cipher).unwrap();
    let direct = direct_listening_status();

    assert_eq!(pairing.snapshot(), Value::Null);
    assert!(!pairing.poll());

    // Open invite.
    pairing
        .request(&json!({ "action": "invite" }), &direct, None)
        .unwrap();
    assert!(pairing.poll());
    assert!(!pairing.poll());

    let snap = pairing.snapshot();
    assert_eq!(snap["state"], "waiting");
    assert_eq!(snap["codeId"], 1);
    assert_eq!(snap["linkRevision"], 1);
    assert!(snap.get("link").is_none());

    // Copy link returns secret fragment only to local owner.
    let copied = pairing
        .copy_link(&json!({ "action": "copy", "codeId": 1 }), &direct, false)
        .unwrap();
    let link = copied["link"].as_str().unwrap();
    let (link_key, secret) = decode_pairing_secret_from_link(link);
    assert_eq!(link_key, pairing.public_key());

    // Raw request("display") validates cleanly too.
    pairing
        .request(&json!({ "action": "display", "codeId": 1 }), &direct, None)
        .unwrap();

    // Device completes IKpsk1 handshake and polls hello while owner confirms.
    let client_key = StaticKeypair::generate().unwrap();
    let psk = Psk::new(secret);
    let (_ch, mut attempt, hash) = complete_ikpsk1_handshake(&pairing, &client_key, &psk).unwrap();

    let raw_hello = make_pairing_hello("Alice Phone", None, None);
    assert_eq!(attempt.hello(&raw_hello), Ok(None));
    assert!(pairing.poll());

    let confirm = pairing.snapshot();
    assert_eq!(confirm["state"], "confirm");
    assert_eq!(confirm["codeId"], 1);
    assert_eq!(confirm["requestId"], 1);
    assert_eq!(confirm["name"], "Alice Phone");
    assert_eq!(confirm["known"], false);
    assert_eq!(confirm["code"], pairing_verification_code(&hash));

    // Repeated 50ms poll stays Ok(None) until owner answers.
    assert_eq!(attempt.hello(&raw_hello), Ok(None));

    // Owner approves.
    pairing
        .request(
            &json!({ "action": "answer", "codeId": 1, "requestId": 1, "accept": true }),
            &direct,
            None,
        )
        .unwrap();
    assert_eq!(pairing.snapshot()["approved"], true);

    // Next poll persists device and returns authenticated Peer without browser feature.
    let peer: Peer = attempt.hello(&raw_hello).unwrap().expect("paired peer");
    assert_eq!(peer.id, device_id_from_public_key(client_key.public_key()));
    assert_eq!(peer.name, "Alice Phone");
    assert!(!peer.features().iter().any(|f| f == "browser"));
    assert!(peer.features().iter().any(|f| f == "image-refs"));
    assert!(pairing.allowed(&peer));

    let added = pairing.snapshot();
    assert_eq!(added["state"], "added");
    assert_eq!(added["codeId"], 1);

    // Subsequent Noise IK connection succeeds for both control and data roles.
    let (_ch2, mut ik_attempt) = complete_ik_handshake(&pairing, &client_key).unwrap();
    let control_peer = ik_attempt
        .hello(&make_known_hello(None, None))
        .unwrap()
        .expect("known control peer");
    assert_eq!(control_peer.id, peer.id);
    assert!(!control_peer.is_data());

    let (_ch3, mut data_attempt) = complete_ik_handshake(&pairing, &client_key).unwrap();
    let data_peer = data_attempt
        .hello(&make_known_hello(None, Some("data")))
        .unwrap()
        .expect("known data peer");
    assert_eq!(data_peer.id, peer.id);
    assert!(data_peer.is_data());
}

#[test]
fn rejects_unpaired_data_role_unknown_keys_and_five_wrong_psk_attempts() {
    let dir = tempdir().unwrap();
    let profile = dir.path().join("profile");
    fs::create_dir(&profile).unwrap();

    let cipher = SyntheticCipher::encrypted();
    let pairing = new_test_pairing(&profile, &cipher).unwrap();
    let direct = direct_listening_status();
    pairing
        .request(&json!({ "action": "invite" }), &direct, None)
        .unwrap();
    let copied = pairing
        .copy_link(&json!({ "action": "copy", "codeId": 1 }), &direct, false)
        .unwrap();
    let (_, secret) = decode_pairing_secret_from_link(copied["link"].as_str().unwrap());

    // Unknown static key over IK is rejected without spending pairing code attempts.
    let stranger_key = StaticKeypair::generate().unwrap();
    for _ in 0..6 {
        assert_eq!(
            complete_ik_handshake(&pairing, &stranger_key).err(),
            Some("operation_restricted")
        );
    }
    assert_eq!(pairing.snapshot()["state"], "waiting");

    // Pairing attempt declaring `role: "data"` is rejected and releases the code.
    let psk = Psk::new(secret);
    let (_ch, mut attempt, _) = complete_ikpsk1_handshake(&pairing, &stranger_key, &psk).unwrap();
    assert_eq!(
        attempt.hello(&make_pairing_hello("Bad Data Peer", None, Some("data"))),
        Err("invalid")
    );
    assert_eq!(pairing.snapshot()["state"], "waiting");

    // Remaining 4 wrong IKpsk1 handshakes (total 5 failed attempts) void the code.
    let wrong_psk = Psk::new([0x99u8; PSK_LEN]);
    for _ in 0..4 {
        let mut init = HandshakeInitiator::new(InitiatorConfig::pairing(
            &stranger_key,
            pairing.public_key(),
            &wrong_psk,
        ))
        .unwrap();
        let msg1 = init.write_message_1(&[]).unwrap();
        assert_eq!(pairing.respond(&msg1).err(), Some("auth_required"));
    }
    assert_eq!(pairing.snapshot()["state"], "void");
    assert_eq!(pairing.snapshot()["reason"], "attempts");
}

#[test]
fn drop_releases_claim_and_expiry_and_stop_cancel_unconfirmed() {
    let dir = tempdir().unwrap();
    let profile = dir.path().join("profile");
    fs::create_dir(&profile).unwrap();

    let cipher = SyntheticCipher::encrypted();
    let pairing = new_test_pairing(&profile, &cipher).unwrap();
    let direct = direct_listening_status();
    pairing
        .request(&json!({ "action": "invite" }), &direct, None)
        .unwrap();
    let copied = pairing
        .copy_link(&json!({ "action": "copy", "codeId": 1 }), &direct, false)
        .unwrap();
    let (_, secret) = decode_pairing_secret_from_link(copied["link"].as_str().unwrap());
    let psk = Psk::new(secret);

    // Claim code, move to confirm, then drop Attempt (simulating read timeout / disconnect).
    let client_a = StaticKeypair::generate().unwrap();
    {
        let (_ch, mut attempt, _) = complete_ikpsk1_handshake(&pairing, &client_a, &psk).unwrap();
        assert_eq!(
            attempt.hello(&make_pairing_hello("Phone A", None, None)),
            Ok(None)
        );
        assert_eq!(pairing.snapshot()["state"], "confirm");
    }
    // Dropping Attempt released the claim back to waiting with incremented linkRevision.
    assert!(pairing.poll());
    let reopened = pairing.snapshot();
    assert_eq!(reopened["state"], "waiting");
    assert_eq!(reopened["codeId"], 1);
    assert_eq!(reopened["linkRevision"], 2);

    // Advance past 5-minute TTL -> poll reports expiration.
    set_now(&pairing, BASE_NOW_MS + super::PAIRING_TTL_MS + 1);
    assert!(pairing.poll());
    assert_eq!(pairing.snapshot()["state"], "void");
    assert_eq!(pairing.snapshot()["reason"], "expired");

    // stop() cancels unconfirmed invite.
    set_now(&pairing, BASE_NOW_MS + super::PAIRING_TTL_MS + 10);
    pairing
        .request(&json!({ "action": "invite" }), &direct, None)
        .unwrap();
    assert_eq!(pairing.snapshot()["codeId"], 2);
    pairing.stop();
    assert!(pairing.poll());
    assert_eq!(pairing.snapshot()["state"], "void");
    assert_eq!(pairing.snapshot()["reason"], "stopped");
}

#[test]
fn cross_account_guard_and_allowed_fail_closed_on_revoked_hidden_and_other_account() {
    let dir = tempdir().unwrap();
    let profile = dir.path().join("profile");
    fs::create_dir(&profile).unwrap();
    write_account(&profile, "account-a");

    let cipher = SyntheticCipher::encrypted();
    let pairing = new_test_pairing(&profile, &cipher).unwrap();
    let direct = direct_listening_status();
    pairing
        .request(&json!({ "action": "invite" }), &direct, None)
        .unwrap();
    let copied = pairing
        .copy_link(&json!({ "action": "copy", "codeId": 1 }), &direct, false)
        .unwrap();
    let (_, secret) = decode_pairing_secret_from_link(copied["link"].as_str().unwrap());
    let psk = Psk::new(secret);

    // Cross-account pairing is turned away without voiding the open code.
    let stranger = StaticKeypair::generate().unwrap();
    let (_ch, mut bad_attempt, _) = complete_ikpsk1_handshake(&pairing, &stranger, &psk).unwrap();
    assert_eq!(
        bad_attempt.hello(&make_pairing_hello("Other", Some("account-b"), None)),
        Err("other_account")
    );
    assert_eq!(pairing.snapshot()["state"], "waiting");

    // Same-account pairing succeeds.
    let owner_phone = StaticKeypair::generate().unwrap();
    let (_ch2, mut ok_attempt, _) =
        complete_ikpsk1_handshake(&pairing, &owner_phone, &psk).unwrap();
    let ok_hello = make_pairing_hello("Owner Phone", Some("account-a"), None);
    assert_eq!(ok_attempt.hello(&ok_hello), Ok(None));
    let req_id = pairing.snapshot()["requestId"].as_u64().unwrap();
    pairing
        .request(
            &json!({ "action": "answer", "codeId": 1, "requestId": req_id, "accept": true }),
            &direct,
            None,
        )
        .unwrap();
    let peer = ok_attempt.hello(&ok_hello).unwrap().expect("peer");
    assert!(pairing.allowed(&peer));

    // Switching host to another account fails `allowed(&peer)` closed.
    write_account(&profile, "account-b");
    assert!(!pairing.allowed(&peer));
    let (_channel, mut switched) = complete_ik_handshake(&pairing, &owner_phone).unwrap();
    assert_eq!(
        switched.hello(&make_known_hello(Some("account-b"), Some("data"))),
        Err("other_account")
    );

    // Switching back restores `allowed(&peer)`.
    write_account(&profile, "account-a");
    assert!(pairing.allowed(&peer));

    // Marking the stored record hidden or removing it fails `allowed(&peer)` closed.
    let devices_path = profile.join("remote").join("devices.json");
    let mut doc: Value = serde_json::from_slice(&fs::read(&devices_path).unwrap()).unwrap();
    doc["devices"][0]["hidden"] = Value::Bool(true);
    doc["devices"][0]["revoked"] = Value::Bool(true);
    fs::write(&devices_path, serde_json::to_vec(&doc).unwrap()).unwrap();
    assert!(!pairing.allowed(&peer));
    crate::desktop::hosting::store::rename_device_offline(
        &profile,
        &peer.id,
        "Renamed",
        BASE_NOW_MS + 1,
    )
    .unwrap();
    let after: Value = serde_json::from_slice(&fs::read(&devices_path).unwrap()).unwrap();
    assert_eq!(after["devices"][0]["hidden"], true);
    assert_eq!(after["devices"][0]["revoked"], true);
    assert!(!pairing.allowed(&peer));

    // Moving device to removed list fails both `allowed` and subsequent IK `hello`.
    doc["devices"] = json!([]);
    doc["removed"] = json!([{
        "id": peer.id,
        "publicKey": STANDARD.encode(owner_phone.public_key()),
        "removedAt": BASE_NOW_MS + 100
    }]);
    fs::write(&devices_path, serde_json::to_vec(&doc).unwrap()).unwrap();
    assert!(!pairing.allowed(&peer));

    let (_ch3, mut rem_attempt) = complete_ik_handshake(&pairing, &owner_phone).unwrap();
    assert_eq!(
        rem_attempt.hello(&make_known_hello(Some("account-a"), None)),
        Err("removed")
    );
}
