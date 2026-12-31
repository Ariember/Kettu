use super::*;
#[cfg(windows)]
mod direct;
use crate::desktop::ssh::secrets::SystemCipher;
use russh::{
    Channel, ChannelId,
    keys::{PrivateKey, ssh_key::private::Ed25519Keypair},
    server,
};
use std::sync::atomic::AtomicUsize;

struct Fixture(Arc<AtomicUsize>);

#[test]
fn encrypted_key_requires_the_correct_passphrase_and_pins_the_decrypted_public_key() {
    let key = PrivateKey::from(Ed25519Keypair::from_seed(&[21; 32]));
    let mut encoded = Vec::new();
    russh::keys::encode_pkcs8_pem_encrypted(&key, b"test-only", 2048, &mut encoded).unwrap();
    let pem = String::from_utf8(encoded).unwrap();
    for pass in [None, Some("incorrect")] {
        assert!(!matches!(
            keys::validate_private_key_for_managed_key(&pem, pass),
            keys::PrivateKeyValidation::Derived(_)
        ));
    }
    let keys::PrivateKeyValidation::Derived(public) =
        keys::validate_private_key_for_managed_key(&pem, Some("test-only"))
    else {
        panic!("valid encrypted key rejected")
    };
    assert_eq!(public.algorithm, "ssh-ed25519");
    assert_eq!(public.fingerprint, fingerprint(key.public_key()));
}

impl server::Handler for Fixture {
    type Error = russh::Error;
    async fn auth_password(
        &mut self,
        user: &str,
        password: &str,
    ) -> Result<server::Auth, Self::Error> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(if user == "tester" && password == "test-only" {
            server::Auth::Accept
        } else {
            server::Auth::reject()
        })
    }
    async fn channel_open_session(
        &mut self,
        _: Channel<server::Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }
    async fn exec_request(
        &mut self,
        id: ChannelId,
        command: &[u8],
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        assert_eq!(command, REMOTE_OS_PROBE_COMMAND.as_bytes());
        session.channel_success(id)?;
        session.data(id, b"__KETTU_OS__=Linux|Fixture\n".as_slice())?;
        session.exit_status_request(id, 0)?;
        session.eof(id)?;
        session.close(id)
    }
}

#[test]
fn loopback_draft_never_sends_a_password_before_verifying_the_host() {
    let root = tempfile::tempdir().unwrap();
    let key = PrivateKey::from(Ed25519Keypair::from_seed(&[22; 32]));
    let expected = fingerprint(key.public_key());
    let mut config = server::Config::default();
    config.keys.push(key);
    config.auth_rejection_time = Duration::ZERO;
    let config = Arc::new(config);
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let attempts = Arc::new(AtomicUsize::new(0));
    let seen = attempts.clone();
    let task = std::thread::spawn(move || {
        runtime().unwrap().block_on(async {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            for _ in 0..3 {
                let (stream, _) = tokio::time::timeout(Duration::from_secs(10), listener.accept())
                    .await
                    .unwrap()
                    .unwrap();
                if let Ok(session) =
                    server::run_stream(config.clone(), stream, Fixture(seen.clone())).await
                {
                    let _ = session.await;
                }
            }
        })
    });
    let mut req = json!({"action":"probeDraft","requestId":"draft","host":"127.0.0.1","port":address.port(),"username":"tester",
        "login":{"kind":"typed","authType":"managed_password","password":"test-only"}});
    let probe = |data: &Value| {
        auxiliary(
            root.path(),
            data.as_object().unwrap(),
            &Dialogue::new(data, |_| panic!("unexpected prompt")),
            &SystemCipher,
        )
        .unwrap()
    };
    let discovered = probe(&req);
    assert_eq!(discovered["status"], "new_fingerprint");
    assert_eq!(discovered["fingerprint"], expected);
    let other = PrivateKey::from(Ed25519Keypair::from_seed(&[34; 32]));
    req["trustedKey"] =
        json!({"algorithm":"ssh-ed25519","fingerprint":fingerprint(other.public_key())});
    assert_eq!(probe(&req)["status"], "mismatch");
    assert_eq!(attempts.load(Ordering::SeqCst), 0);
    req["trustedKey"]["fingerprint"] = json!(expected);
    let verified = probe(&req);
    assert_eq!(verified["status"], "verified");
    assert!(!verified.to_string().contains("test-only"));
    task.join().unwrap();
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
}
