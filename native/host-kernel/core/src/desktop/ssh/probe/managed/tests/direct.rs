//! Real direct-tcpip traffic over two pinned SSH servers. The inner server
//! exists only inside the jump channel and is unreachable over TCP.
use super::*;
use crate::desktop::ssh::{
    binding,
    channel::{ConnectRequest, DaemonChannel, LoopbackTarget, RecvEvent},
    hub::{HubIdentity, derive_host_id},
    secrets::{SshCredentialSecret, SshSecretsStore},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::fs;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn key(seed: u8) -> PrivateKey {
    PrivateKey::from(Ed25519Keypair::from_seed(&[seed; 32]))
}

fn config(seed: u8) -> Arc<server::Config> {
    let mut config = server::Config::default();
    config.keys.push(key(seed));
    config.auth_rejection_time = Duration::ZERO;
    Arc::new(config)
}

struct Jump(Arc<AtomicUsize>);
struct Endpoint(Arc<AtomicUsize>);

impl server::Handler for Jump {
    type Error = russh::Error;
    async fn auth_password(
        &mut self,
        user: &str,
        password: &str,
    ) -> Result<server::Auth, Self::Error> {
        Ok(if user == "jump" && password == "jump-only" {
            server::Auth::Accept
        } else {
            server::Auth::reject()
        })
    }
    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<server::Msg>,
        host: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        assert_eq!((host, port), ("target.example", 2222));
        reply.accept().await;
        let fixture = Endpoint(self.0.clone());
        tokio::spawn(async move {
            if let Ok(session) =
                server::run_stream(config(23), channel.into_stream(), fixture).await
            {
                let _ = session.await;
            }
        });
        Ok(())
    }
}

impl server::Handler for Endpoint {
    type Error = russh::Error;
    async fn auth_password(
        &mut self,
        user: &str,
        password: &str,
    ) -> Result<server::Auth, Self::Error> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(if user == "tester" && password == "target-only" {
            server::Auth::Accept
        } else {
            server::Auth::reject()
        })
    }
    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<server::Msg>,
        host: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        assert_eq!((host, port), ("127.0.0.1", 47821));
        reply.accept().await;
        tokio::spawn(async move {
            let mut stream = channel.into_stream();
            let mut payload = [0; 4];
            stream.read_exact(&mut payload).await.unwrap();
            assert_eq!(&payload, b"ping");
            stream.write_all(b"pong").await.unwrap();
            let _ = stream.read(&mut payload).await;
        });
        Ok(())
    }
}

#[test]
fn managed_direct_requires_explicit_binding_checks_pins_and_forwards_via_jump() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path();
    let identity = HubIdentity::from_private_bytes([11; 32]).unwrap();
    let host_id = derive_host_id(&[18; 32]);
    fs::create_dir(profile.join("remote")).unwrap();
    let hosts = profile.join("remote/hosts.json");
    fs::write(&hosts,json!({"version":1,"hosts":[{
        "id":host_id,"publicKey":STANDARD.encode([18;32]),"name":"Target","addresses":[],
        "removed":false,"ssh":{"target":"tester@target.example","sshPort":2222,"port":47821,"startup":"manual"}
    }]}).to_string()).unwrap();
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let vault = profile.join("ssh-servers.json");
    let server = |id: &str, host: &str, port: u16, user: &str, seed| {
        json!({
            "id":id,"host":host,"alias":id,"port":port,"username":user,"groups":[],"tier":"standard",
            "updatedAt":1,"note":"","signIn":"credential","credentialId":id,
            "hostKey":{"algorithm":"ssh-ed25519","verifiedAt":1,"fingerprint":fingerprint(key(seed).public_key())}
        })
    };
    let mut stored = json!({
        "version":1,"enabled":true,"configSignInMigrated":true,
        "credentials":[{"id":"jump","name":"jump","authType":"managed_password","updatedAt":1},
                       {"id":"target","name":"target","authType":"managed_password","updatedAt":1}],
        "servers":[server("jump","127.0.0.1",address.port(),"jump",22),
                   server("target","target.example",2222,"tester",24)]
    });
    stored["servers"][1]["jumpServerId"] = json!("jump");
    fs::write(&vault, stored.to_string()).unwrap();
    let mut secrets = SshSecretsStore::load(profile, &SystemCipher).unwrap();
    for id in ["jump", "target"] {
        secrets
            .set(
                profile,
                &SystemCipher,
                id,
                SshCredentialSecret {
                    password: Some(format!("{id}-only")),
                    passphrase: None,
                    private_key: None,
                },
            )
            .unwrap();
    }
    let before = binding::directory(profile).unwrap().pop().unwrap();
    assert!(binding::bind_server(profile, &before, Some("jump"), identity.clone()).is_err());
    let secrets_path = profile.join("ssh-secrets.json");
    let encrypted = fs::read(&secrets_path).unwrap();
    fs::write(
        &secrets_path,
        json!({"version":1,"encrypted":false,"plainText":true,"payload":{}}).to_string(),
    )
    .unwrap();
    assert!(matches!(
        binding::bind_server(profile, &before, Some("target"), identity.clone()),
        Err("operation_restricted")
    ));
    fs::write(&secrets_path, &encrypted).unwrap();
    let mut malformed = stored.clone();
    malformed["servers"][0]["tier"] = Value::Null;
    fs::write(&vault, malformed.to_string()).unwrap();
    assert!(matches!(
        binding::bind_server(profile, &before, Some("target"), identity.clone()),
        Err("operation_restricted")
    ));
    fs::write(&vault, stored.to_string()).unwrap();
    assert!(!fs::read_to_string(&hosts).unwrap().contains("serverId"));
    let (bound, _) =
        binding::bind_server(profile, &before, Some("target"), identity.clone()).unwrap();
    assert!(binding::bind_server(profile, &before, None, identity.clone()).is_err());
    let config_saved = binding::saved_config(profile, &host_id, identity.clone()).unwrap();
    let request = ConnectRequest::direct(config_saved.target, LoopbackTarget::ipv4(47821).unwrap());
    fs::write(&vault, malformed.to_string()).unwrap();
    let invalid = DaemonChannel::start(request.clone()).err().unwrap();
    assert_eq!(invalid.code(), "ssh_auth");
    assert!(!invalid.can_fallback_to_host());
    fs::write(&vault, stored.to_string()).unwrap();
    let mut wrong = request.clone();
    wrong.mode = crate::desktop::ssh::channel::ConnectMode::Direct {
        target: LoopbackTarget::ipv4(47822).unwrap(),
    };
    assert!(matches!(
        DaemonChannel::start(wrong),
        Err(crate::desktop::ssh::channel::ChannelError::InvalidRequest(
            _
        ))
    ));
    let attempts = Arc::new(AtomicUsize::new(0));
    let observed = attempts.clone();
    let task = std::thread::spawn(move || {
        runtime().unwrap().block_on(async {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            for _ in 0..2 {
                let (stream, _) = tokio::time::timeout(TIMEOUT, listener.accept())
                    .await
                    .unwrap()
                    .unwrap();
                let handle = server::run_stream(config(22), stream, Jump(observed.clone()))
                    .await
                    .unwrap();
                let _ = tokio::time::timeout(TIMEOUT, handle).await.unwrap();
            }
        })
    });
    let error = DaemonChannel::start(request.clone()).err().unwrap();
    assert_eq!(error.code(), "ssh_host_changed");
    assert!(!error.can_fallback_to_host());
    assert_eq!(attempts.load(Ordering::SeqCst), 0);
    stored["servers"][1]["hostKey"]["fingerprint"] = json!(fingerprint(key(23).public_key()));
    fs::write(&vault, stored.to_string()).unwrap();
    let channel = DaemonChannel::start(request.clone()).unwrap();
    channel.send(b"ping").unwrap();
    assert_eq!(
        channel.recv(Duration::from_secs(3)).unwrap(),
        RecvEvent::Data(b"pong".to_vec())
    );
    channel.cancel();
    drop(channel);
    task.join().unwrap();
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    binding::bind_server(profile, &bound, None, identity).unwrap();
    let revoked = DaemonChannel::start(request).err().unwrap();
    assert_eq!(revoked.code(), "ssh_auth");
    assert!(!revoked.can_fallback_to_host());
}
