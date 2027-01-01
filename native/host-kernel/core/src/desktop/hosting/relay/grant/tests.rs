use super::*;
use serde_json::json;

#[test]
fn expiry_uses_server_time_and_rejects_invalid_credentials() {
    let clock = server_time("Wed, 21 Oct 2015 07:28:00 GMT").unwrap();
    let mut response = json!({"token":"relay","expiresAt":clock+9000});
    let grant = parse(response.clone(), 1000, Some(clock)).unwrap();
    assert_eq!(grant.expires_at, 10_000);
    assert!(grant.community && !grant.official);
    response["expiresIn"] = json!(4);
    assert_eq!(
        parse(response.clone(), 1000, Some(clock))
            .unwrap()
            .expires_at,
        5000
    );
    response["expiresIn"] = Value::Null;
    assert!(parse(response.clone(), 1000, Some(clock + 9000)).is_err());
    for token in ["".to_owned(), "bad\ntoken".to_owned(), "x".repeat(4097)] {
        response["token"] = json!(token);
        assert!(parse(response.clone(), 1000, None).is_err());
    }
}

#[test]
fn only_explicit_entitlements_enable_official_and_response_precedes_payload() {
    let claims = URL_SAFE_NO_PAD.encode(br#"{"g":["official"]}"#);
    let mut body = json!({"token":format!("kr1.{claims}.signature"),"expiresAt":5000});
    let grant = parse(body.clone(), 1000, None).unwrap();
    assert!(grant.community && grant.official);
    body["relay_groups"] = json!(["community", "unknown"]);
    let grant = parse(body.clone(), 1000, None).unwrap();
    assert!(grant.community && !grant.official);
    body["relayGroups"] = json!(["community", "official"]);
    let grant = parse(body, 1000, None).unwrap();
    assert!(grant.community && grant.official);
}

#[test]
fn stale_account_cannot_start_an_exchange() {
    let profile = tempfile::tempdir().unwrap();
    let path = profile.path();
    assert_eq!(check_account(path, "abc"), Err("signed_out"));
    std::fs::create_dir(path.join("remote")).unwrap();
    let account = json!({
        "version":1,"encrypted":true,"plainText":false,"token":"sealed","subscription":"free",
        "profile":{"id":"other","email":"a@example.org","avatarUrl":null,"name":null}
    });
    std::fs::write(path.join("remote/account.json"), account.to_string()).unwrap();
    assert_eq!(check_account(path, "abc"), Err("account_changed"));
    assert_eq!(check_account(path, "other"), Ok(()));
}

#[test]
fn region_vectors_require_exact_signature_key_and_nondecreasing_serial() {
    let docs: Value = serde_json::from_str(include_str!(
        "../../../../../../../../src/shared/remote/relay-vectors.json"
    ))
    .unwrap();
    let cases = &docs["regions"];
    let key = cases["key"]["publicKey"].as_str().unwrap();
    let signed = &cases["signed"];
    assert!(regions::verify(signed, 0, regions::KEYS).is_none());
    let keys = &[("t1", key)];
    let list = regions::verify(signed, 42, keys).unwrap();
    assert!(regions::verify(signed, 43, keys).is_none());
    let mut changed = signed.clone();
    changed["payload"] = json!(URL_SAFE_NO_PAD.encode(br#"{"v":1,"serial":43}"#));
    assert!(regions::verify(&changed, 42, keys).is_none());
    let selected = regions::select(&list, true, true, "en");
    assert_eq!(main_region().origin, regions::MAIN);
    assert_eq!(selected.len(), 2);
    assert!(selected.iter().all(|r| r.slot == "community"));
    assert!(
        selected
            .iter()
            .any(|r| r.origin == "https://hk-1.relay.kettu.sh" && r.pin.is_none())
    );
    assert!(
        selected
            .iter()
            .any(|r| r.origin == "https://203.0.113.7:7443" && r.pin.is_some())
    );
    assert!(regions::select(&list, false, true, "en").is_empty());
}

#[test]
fn routing_is_bounded_and_never_downgrades_pins_or_premium() {
    let mut candidates: Vec<_> = [
        "https://node.kettu.sh", "https://relay.kettu.sh", "https://evil.example",
        "http://node.kettu.sh", "https://node.kettu.sh@elsewhere.example",
        "https://other.kettu.sh", "https://more.kettu.sh","https://third.kettu.sh",
    ].iter().enumerate().map(|(index,url)| json!({
        "id":format!("r{index}"), "url":url, "name":"region", "group":"official", "state":"active"
    })).collect();
    candidates[0]["pin"] = json!("pinned");
    candidates.extend([
        json!({"id":"ip-no-pin","url":"https://203.0.113.7:8443","state":"active"}),
        json!({"id":"ip-no-port","url":"https://203.0.113.7","pin":URL_SAFE_NO_PAD.encode([0;32]),"state":"active"}),
        json!({"id":"ip-bad-pin","url":"https://203.0.113.7:8443","pin":"invalid","state":"active"})
    ]);
    candidates[5]["names"] = json!({"zh-CN":"local"});
    candidates[6]["pin"] = Value::Null;
    candidates[6].as_object_mut().unwrap().remove("name");
    let doc = json!({"regions":candidates});
    let selected = regions::select(&doc, false, true, "zh-CN");
    assert_eq!(selected.len(), 2);
    assert_eq!(selected[0].name, "local");
    assert_eq!(selected[0].origin, "https://other.kettu.sh");
    assert_eq!(selected[1].origin, "https://more.kettu.sh");
    assert_eq!(selected[1].name, "r6");
    assert!(selected.iter().all(|node| node.slot == "official"));
    let community = regions::select(&doc, true, false, "en");
    assert!(community.is_empty());
}
