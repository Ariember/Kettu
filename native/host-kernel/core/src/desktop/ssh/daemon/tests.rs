use super::*;
use crate::transport::channel::{BlockingChannel, ChannelConfig, ChannelMessage, InitiatorConfig};
use crate::transport::session::parse_welcome;
use tempfile::tempdir;

fn pair(root: &Path, key: &StaticKeypair) {
    authorize(root,&json!({"device":{"publicKey":STANDARD.encode(key.public_key()),"kind":"desktop","name":"Client"}})).unwrap();
}

#[test]
fn pinned_peer_opens_catalog_over_the_real_encrypted_socket_and_revocation_closes_it() {
    let dir = tempdir().unwrap();
    let host = Arc::new(wire::Host::new(
        dir.path().to_owned(),
        identity(dir.path()).unwrap(),
    ));
    let host_key = *host.key.public_key();
    assert_eq!(*identity(dir.path()).unwrap().public_key(), host_key);
    let client = StaticKeypair::generate().unwrap();
    let local = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = local.local_addr().unwrap();
    let server = thread::spawn(move || {
        for _ in 0..2 {
            let (socket, _) = local.accept().unwrap();
            assert_eq!(wire::session(host.clone(), socket), Err(RESTRICTED));
        }
    });
    let connect = || {
        let stream = TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        BlockingChannel::connect_initiator(
            stream.try_clone().unwrap(),
            stream,
            InitiatorConfig::paired(&client, host_key),
            &[],
            ChannelConfig::default(),
        )
    };
    assert!(connect().is_err());
    pair(dir.path(), &client);
    let (mut channel, _) = connect().unwrap();
    channel.send_json(&json!({"type":"hello","protocol":{"min":1,"max":4},"client":{"kind":"desktop","version":"1.0","platform":"win32"}})).unwrap();
    let Some(ChannelMessage::Json(welcome)) = channel.recv().unwrap() else {
        panic!("welcome")
    };
    let welcome = parse_welcome(&welcome).unwrap();
    assert_eq!(welcome.device.id, derive_host_id(client.public_key()));
    for (id, method) in [
        "projects.list",
        "sessions.list",
        "agents.list",
        "terminals.create",
    ]
    .iter()
    .enumerate()
    {
        channel
            .send_json(&json!({"type":"request","id":id,"method":method,"params":null}))
            .unwrap();
        let Some(ChannelMessage::Json(response)) = channel.recv().unwrap() else {
            panic!("response")
        };
        assert_eq!(response["id"], id);
        if *method == "terminals.create" {
            assert_eq!(response["error"]["code"], "restricted");
        } else {
            assert!(response["result"].is_array(), "{response}");
        }
    }
    fs::remove_file(dir.path().join(format!(
        "device-{}.json",
        derive_host_id(client.public_key())
    )))
    .unwrap();
    assert!(channel.recv().unwrap().is_none());
    server.join().unwrap();
}

#[test]
fn registration_rejects_malformed_or_untrusted_keys_and_never_replaces_a_bad_pin() {
    let dir = tempdir().unwrap();
    let path = dir.path();
    assert_eq!(
        authorize(
            path,
            &json!({"device":{"publicKey":"bad","kind":"desktop","name":"Client"}})
        ),
        Err(INVALID)
    );
    fs::write(path.join("host.key"), b"invalid").unwrap();
    assert!(identity(path).is_err());
    assert_eq!(fs::read(path.join("host.key")).unwrap(), b"invalid");
    assert_eq!(bridge(path, 22), Err(STOPPED));
}

#[test]
fn listed_project_is_required_for_file_rpcs_and_profile_is_never_a_project() {
    let dir = tempdir().unwrap();
    let profile = dir.path().join("private/Oinas");
    fs::create_dir_all(&profile).unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir(&repo).unwrap();
    fs::write(repo.join("note.txt"), "local to remote").unwrap();
    let rpc = Arc::new(rpc::Daemon::new(profile.clone()));
    let read = json!({"projectPath":repo,"path":"note.txt","asText":true});
    let mut watches = rpc::Watches::default();
    assert_eq!(watches.update(&rpc, "files.watch", &read), Err(RESTRICTED));
    assert_eq!(rpc.dispatch("files.read", &read), Err(RESTRICTED));
    assert_eq!(
        rpc.dispatch("projects.add", &json!({"path":profile})),
        Err(RESTRICTED)
    );
    assert_eq!(
        rpc.dispatch("projects.add", &json!({"path":dir.path()})),
        Err(RESTRICTED)
    );
    #[cfg(windows)]
    assert_eq!(
        rpc.dispatch(
            "projects.add",
            &json!({"path":dir.path().join("PRIVATE/OINAS")})
        ),
        Err(RESTRICTED)
    );
    #[cfg(unix)]
    {
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink(&profile, &alias).unwrap();
        assert_eq!(
            rpc.dispatch("projects.add", &json!({"path":alias})),
            Err(RESTRICTED)
        );
    }
    let project = rpc.dispatch("projects.add", &json!({"path":repo})).unwrap();
    let read = json!({"projectPath":project["path"],"path":"note.txt","asText":true});
    let file = rpc.dispatch("files.read", &read).unwrap();
    assert_eq!(file["text"], "local to remote");
    watches.update(&rpc, "files.watch", &read).unwrap();
    fs::write(repo.join("new.txt"), "changed").unwrap();
    let start = Instant::now();
    loop {
        if let Some(event) = watches.events().next() {
            assert_eq!(
                event,
                json!({"type":"files.changed","projectPath":project["path"]})
            );
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(4));
        thread::sleep(Duration::from_millis(30));
    }
    watches.update(&rpc, "files.unwatch", &read).unwrap();
    assert!(watches.events().next().is_none());
    fs::create_dir(repo.join("dest")).unwrap();
    for (method, file) in [("files.copy", "note.txt"), ("files.move", "new.txt")] {
        let paths = rpc
            .dispatch(
                method,
                &json!({"projectPath":project["path"],"paths":[file],"folder":"dest"}),
            )
            .unwrap();
        assert_eq!(paths, json!([format!("dest/{file}")]));
        assert!(repo.join("dest").join(file).is_file());
        assert_eq!(repo.join(file).exists(), method == "files.copy");
    }
    assert!(
        rpc.dispatch(
            "files.read",
            &json!({"projectPath":project["path"],"path":"../private/host.key"})
        )
        .is_err()
    );
    assert_eq!(
        rpc.dispatch("sessions.cancel", &json!({"sessionId":"unknown"})),
        Err("not_found")
    );
}

#[test]
fn remote_permission_tiers_limit_native_modes() {
    assert_eq!(
        rpc::create_options("claude-code", &json!({"permissionMode":"ask"})).unwrap(),
        json!({"mode":"default"})
    );
    assert_eq!(
        rpc::create_options("codex", &json!({"permissionMode":"ask"})).unwrap(),
        json!({"mode":"read-only"})
    );
    let options = json!({"mode":"workspace-write","reasoning_effort":"high"});
    assert_eq!(
        rpc::create_options(
            "codex",
            &json!({"permissionMode":"accept-edits","options":options})
        )
        .unwrap(),
        options
    );
    assert_eq!(
        rpc::create_options("codex", &json!({"permissionMode":"ask","options":options})),
        Err(RESTRICTED)
    );
    assert_eq!(
        rpc::create_options(
            "claude-code",
            &json!({"permissionMode":"ask","options":{"mode":"bypassPermissions"}})
        ),
        Err(RESTRICTED)
    );
}
