use super::*;
use crate::desktop::hosting::store::device_id_from_public_key;
use crate::transport::channel::{BlockingChannel, ChannelConfig, InitiatorConfig, StaticKeypair};
use crate::transport::session::parse_welcome;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use std::net::TcpStream as Socket;

#[test]
fn direct_data_lane_requires_a_paired_key_and_an_active_sharing_registration() {
    let profile = tempfile::tempdir().unwrap();
    let listener = Bound::bind(("127.0.0.1", 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let server = Server::start(
        profile.path(),
        "Lab".to_owned(),
        json!([]),
        vec![listener],
        None,
    )
    .unwrap();
    let key = StaticKeypair::generate().unwrap();
    let connect = || {
        let socket = Socket::connect_timeout(&address, Duration::from_secs(2)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        socket
            .set_write_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        BlockingChannel::connect_initiator(
            socket.try_clone().unwrap(),
            socket,
            InitiatorConfig::paired(&key, server.pair().public_key()),
            &[],
            ChannelConfig::default(),
        )
    };
    assert!(connect().is_err());
    assert!(server.online().is_empty());

    let id = device_id_from_public_key(key.public_key());
    let store = profile.path().join("remote/devices.json");
    std::fs::write(
        &store,
        serde_json::to_vec(&json!({
            "version": 1,
            "devices": [{
                "id": id, "publicKey": STANDARD.encode(key.public_key()),
                "name": "Phone", "kind": "ios", "platform": "iOS",
                "model": "iPhone", "addedAt": 1, "lastConnectedAt": null
            }],
            "removed": []
        }))
        .unwrap(),
    )
    .unwrap();

    let (mut channel, _) = connect().unwrap();
    channel
        .send_json(&json!({
            "type":"hello", "role":"data",
            "protocol":{"min":MIN_PROTOCOL_VERSION, "max":PROTOCOL_VERSION},
            "client":{"kind":"ios", "version":"1", "platform":"iOS"},
            "features":[DATA_LANE_FEATURE]
        }))
        .unwrap();
    let Some(ChannelMessage::Json(welcome)) = channel.recv().unwrap() else {
        panic!("paired device did not receive a welcome");
    };
    let welcome = parse_welcome(&welcome).expect("valid native welcome");
    assert_eq!(welcome.device.id, id);
    assert!(server.online().contains(&id));
    channel
        .send_json(&json!({
            "type":"lane.open", "stream":1, "initWindow":262144,
            "target":{"kind":"plugin","pluginId":"sh.kettu.remote-desktop","channel":"rd/control"},
            "meta":{"viewerId":"rd_0123456789abcdef"}
        }))
        .unwrap();
    let Some(ChannelMessage::Json(ack)) = channel.recv().unwrap() else {
        panic!("desktop stream request did not receive an acknowledgement");
    };
    assert_eq!(ack["type"], "lane.ack");
    assert_eq!(ack["ok"], false);
    assert_eq!(ack["error"]["code"], "restricted");
    server.disconnect(&id).unwrap();
    assert!(!server.online().contains(&id));
    assert_eq!(channel.recv().unwrap(), None);
}
