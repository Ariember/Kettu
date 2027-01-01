use super::*;

#[test]
fn binds_only_a_scoped_origin_and_checks_capabilities_and_pins() {
    let pin = URL_SAFE_NO_PAD.encode([13; 32]);
    let mut settings = json!({"hosting":{
        "relayOrder":["own:second","own:first"],
        "ownRelays":[
            {"id":"first","enabled":true,"url":"https://first.example.invalid"},
            {"id":"second","enabled":true,"url":"https://second.example.invalid/","pin":pin},
            {"id":"disabled","enabled":false,"url":"https://disabled.example.invalid"}
        ]
    }});
    let endpoints = ordered(&settings).unwrap();
    assert_eq!(endpoints.len(), 2);
    assert_eq!(endpoints[0].id, "second");
    assert_eq!(endpoints[0].origin, "https://second.example.invalid");
    assert_eq!(endpoints[0].pin.as_deref(), Some(pin.as_str()));
    assert!(pin::config(endpoints[0].pin.as_deref()).is_some());
    assert!(pin::config(Some("wrong-length")).is_none());
    settings["hosting"]["webhookRelayId"] = json!("first");
    let scoped = ordered(&settings).unwrap();
    assert_eq!(scoped.len(), 1);
    assert_eq!(scoped[0].id, "first");
    for url in [
        "https://connectors.kettu.sh",
        "https://www.kettu.sh.",
        "https://connectors.%6bettu.sh",
        "https://user@host.example.invalid",
        "http://external.invalid",
        "https://relay.example.invalid/path",
    ] {
        assert!(endpoint("self", &json!({"url":url})).is_err());
    }
    assert!(endpoint("self", &json!({"url":"http://127.0.0.1:8888","pin":pin})).is_err());
    assert!(capability(&json!({"relay":"kettu","protocol":2,"features":["webhooks"]})).is_err());
    assert_eq!(
        capability(&json!({"relay":"kettu","protocol":1,"features":["sync"]})),
        Ok(false)
    );
}

#[test]
#[cfg(windows)]
fn local_relay_probes_without_credentials_then_uses_only_its_own_key() {
    use super::super::super::connector::validate_target;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
    };
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path();
    fs::create_dir(profile.join("remote")).unwrap();
    let file = profile.join("remote/relay-access-key.json");
    let key = "synthetic-relay-credential-for-test";
    let plain = json!({"local":key,"other":"different-synthetic-key"});
    let encrypted = SystemCredentialCipher
        .encrypt(plain.to_string().as_bytes())
        .unwrap();
    let mut doc =
        json!({"version":2,"encrypted":true,"plainText":false,"keys":STANDARD.encode(encrypted)});
    fs::write(&file, doc.to_string()).unwrap();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", server.local_addr().unwrap());
    let mut raw = json!({"cloud":{"enabled":false},"hosting":{
        "ownRelays":[{"id":"local","enabled":true,"url":origin}]}});
    assert!(can_probe(profile, &raw, &SystemCredentialCipher));
    let worker = std::thread::spawn(move || {
        let (mut stream, _) = server.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut input = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        input.read_line(&mut line).unwrap();
        assert!(line.starts_with("GET /v1 HTTP/"));
        loop {
            line.clear();
            assert!(input.read_line(&mut line).unwrap() > 0);
            assert!(!line.to_ascii_lowercase().starts_with("authorization:"));
            if line == "\r\n" {
                break;
            }
        }
        let body = json!({"relay":"kettu","protocol":1,"features":["webhooks"]}).to_string();
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        )
        .unwrap();
    });
    let grant = Grant::acquire(profile, &raw, None, 100).unwrap();
    worker.join().unwrap();
    assert!(!grant.is_expired_at(100));
    assert!(grant.is_expired_at(100 + RECHECK_MS));
    let (config, target) = grant
        .connector(profile, &raw, vec!["Aaaaaaaaaaaaaaaaaaaa1".into()])
        .unwrap();
    assert_eq!(target.url, origin);
    assert!(target.token.as_bytes() == key.as_bytes());
    assert!(!format!("{target:?}").contains(key));
    assert!(
        validate_target(&target, &config)
            .unwrap()
            .starts_with("ws://127.0.0.1:")
    );
    assert!(validate_target(&target, &ConnectorConfig::default()).is_err());
    assert!(grant.current(profile, &raw));
    raw["hosting"]["ownRelays"][0]["url"] = json!("https://another.invalid");
    assert!(!grant.current(profile, &raw));
    raw["hosting"]["ownRelays"][0]["url"] = json!(origin);
    doc["plainText"] = json!(true);
    fs::write(&file, doc.to_string()).unwrap();
    assert!(!grant.current(profile, &raw));
    assert!(!profile.join("remote/account.json").exists());
    let legacy_key = SystemCredentialCipher.encrypt(key.as_bytes()).unwrap();
    fs::write(&file,json!({"version":1,"encrypted":true,"plainText":false,"privateKey":STANDARD.encode(legacy_key)}).to_string()).unwrap();
    let legacy = json!({"remote":{"ownRelay":{"url":origin},"ownRelayEnabled":true}});
    assert!(can_probe(profile, &legacy, &SystemCredentialCipher));
    assert!(!can_probe(profile, &raw, &SystemCredentialCipher));
}
