use super::super::{settings::load_effective_settings, status::idle_relay};
use super::*;

#[test]
fn only_ready_routes_are_advertised_and_settings_cannot_revive_a_revoked_run() {
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path();
    std::fs::create_dir(profile.join("remote")).unwrap();
    std::fs::write(profile.join("remote/account.json"), json!({
        "version":1, "encrypted":true, "plainText":false,"token":"synthetic","subscription":"free",
        "profile":{"id":"user","email":"user@example.invalid","name":null,"avatarUrl":null}
    }).to_string()).unwrap();
    let mut cfg = load_effective_settings(
        profile,
        &json!({
            "version":1, "hosting":{"enabled":true,"communityRelay":true,"officialRelay":true}
        }),
    )
    .unwrap();
    let relay = Relays::new();
    relay.configure(profile, &cfg);
    let run = relay.0.borrow().clone().unwrap();
    assert_eq!(run.config.account.as_deref(), Some("user"));
    run.update(|s| {
        s.identity = Some(("eh7ddx5bksrgcytl7bkai36se4".into(), [7; 16]));
        s.expires_at = u64::MAX;
        s.nodes.push(Node::connecting(grant::main_region()));
    });
    assert!(relay.route().is_none());
    run.update(|s| s.nodes[0].state = "connected");
    let mut probes = run.measure.subscribe();
    relay.probe(true).unwrap();
    assert!(probes.has_changed().unwrap());
    let _ = probes.borrow_and_update();
    let mut snapshot = idle_relay(&cfg.remote);
    relay.project(&mut snapshot);
    assert_eq!(snapshot["measuring"], true);
    assert_eq!(snapshot["pools"][0]["state"], "upgrade");
    assert_eq!(snapshot["pools"][1]["connected"], 1);
    assert!(!snapshot.to_string().contains("synthetic"));
    cfg.remote.relay_mode = "auto".into();
    cfg.remote.relay_order.reverse();
    relay.configure(profile, &cfg);
    let route = relay.route().unwrap();
    assert_eq!(route.welcome()["policy"]["mode"], "auto");
    assert_eq!(route.urls, ["https://relay.kettu.sh"]);
    cfg.cloud = false;
    relay.configure(profile, &cfg);
    run.update(|s| s.nodes[0].rtt = Some(15));
    assert!(relay.route().is_none());
    let mut snapshot = idle_relay(&cfg.remote);
    relay.project(&mut snapshot);
    assert_eq!(snapshot["issue"], "cloud_disabled");
    assert_eq!(snapshot["pools"][0]["connected"], 0);
    cfg.cloud = true;
    std::fs::remove_file(profile.join("remote/account.json")).unwrap();
    relay.configure(profile, &cfg);
    assert!(relay.route().is_none());
    let mut snapshot = idle_relay(&cfg.remote);
    relay.project(&mut snapshot);
    assert_eq!(snapshot["issue"], "signed_out");
}

#[test]
fn pinned_regions_are_discovered_from_the_signed_list_and_not_sent_as_plain_origins() {
    let mut status = Status {
        identity: Some(("eh7ddx5bksrgcytl7bkai36se4".into(), [7; 16])),
        expires_at: u64::MAX,
        official: true,
        listed: true,
        ..Default::default()
    };
    let mut pinned = Node::connecting(Region {
        origin: "https://203.0.113.7:7443".into(),
        name: "Test".into(),
        slot: "official",
        pin: Some([42; 32]),
    });
    pinned.state = "connected";
    status.nodes.push(pinned);
    let prefs = Preferences {
        priority: true,
        order: vec!["official".into()],
        language: "en".into(),
    };
    let route = status.route(&prefs).unwrap();
    assert_eq!(route.groups, ["official"]);
    assert!(route.urls.is_empty());
    assert!(!route.welcome().to_string().contains("203.0.113.7"));
    status.expires_at = 0;
    assert!(status.route(&prefs).is_none());
}

#[test]
fn no_network_or_identity_without_cloud_and_a_signed_in_profile() {
    let temp = tempfile::tempdir().unwrap();
    let relay = Relays::new();
    for (cloud, issue) in [(true, "signed_out"), (false, "cloud_disabled")] {
        let settings = load_effective_settings(temp.path(), &json!({
            "version":1, "cloud":{"enabled":cloud}, "hosting":{"enabled":true,"communityRelay":true}
        })).unwrap();
        relay.configure(temp.path(), &settings);
        let mut snapshot = idle_relay(&settings.remote);
        relay.project(&mut snapshot);
        assert_eq!(snapshot["issue"], issue);
        assert_eq!(snapshot["pools"][1]["state"], "unavailable");
        assert_eq!(snapshot["pools"][1]["connected"], 0);
        assert!(relay.route().is_none());
        assert_eq!(relay.probe(true), Err("relay_unavailable"));
        assert!(temp.path().read_dir().unwrap().next().is_none());
    }
}
