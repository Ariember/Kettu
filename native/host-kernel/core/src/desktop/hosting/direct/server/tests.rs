use super::*;
use crate::desktop::hosting::store::device_id_from_public_key;
use crate::transport::channel::{BlockingChannel, ChannelConfig, InitiatorConfig, StaticKeypair};
use crate::transport::session::parse_welcome;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use std::net::TcpStream as Socket;

#[tokio::test]
async fn relay_only_pairing_uses_the_same_noise_handshake_and_requires_local_confirmation() {
    use crate::desktop::hosting::relay::Route;
    use crate::transport::channel::{HandshakeInitiator, Psk};
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::{accept_async, connect_async, tungstenite::Message};

    let profile = tempfile::tempdir().unwrap();
    let server =
        Server::start(profile.path(), "Lab".into(), json!([]), vec![], None, false).unwrap();
    let route = Route {
        id: "eh7ddx5bksrgcytl7bkai36se4".into(),
        bytes: [7; 16],
        urls: vec!["https://relay.kettu.sh".into()],
        groups: vec!["community"],
        priority: true,
    };
    let pair = server.pair();
    let off = json!({"state":"off"});
    assert!(
        pair.request(&json!({"action":"invite"}), &off, None)
            .is_err()
    );
    pair.request(&json!({"action":"invite"}), &off, Some(route.clone()))
        .unwrap();
    let code = pair.snapshot()["codeId"].clone();
    let reply = pair
        .copy_link(&json!({"action":"display","codeId":code}), &off, true)
        .unwrap();
    let fragment = reply["link"].as_str().unwrap().split_once('#').unwrap().1;
    let bytes = URL_SAFE_NO_PAD.decode(fragment).unwrap();
    assert_eq!(bytes[0], 2);
    assert_eq!(&bytes[65..81], &route.bytes);
    assert_eq!(bytes[81], 1);
    assert_eq!(&bytes[83..], route.urls[0].as_bytes());
    let key = StaticKeypair::generate().unwrap();
    let psk = Psk::new(bytes[33..65].try_into().unwrap());
    let mut handshake =
        HandshakeInitiator::new(InitiatorConfig::pairing(&key, pair.public_key(), &psk)).unwrap();
    timeout(Duration::from_secs(5), async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (socket, mut peer) = tokio::join!(
            connect_async(format!("ws://{}", listener.local_addr().unwrap())),
            async {
                accept_async(listener.accept().await.unwrap().0)
                    .await
                    .unwrap()
            }
        );
        let incoming = tokio::spawn(
            server
                .host
                .clone()
                .accept_relay(Box::new(socket.unwrap().0)),
        );
        peer.send(Message::binary(handshake.write_message_1(&[]).unwrap()))
            .await
            .unwrap();
        let answer = peer.next().await.unwrap().unwrap().into_data();
        let (_, transport) = handshake.read_message_2(&answer).unwrap();
        let mut channel = FramedChannel::new(transport, ChannelConfig::default()).unwrap();
        let hello = ChannelMessage::Json(json!({
            "type":"hello","protocol":{"min":MIN_PROTOCOL_VERSION,"max":PROTOCOL_VERSION},
            "client":{"kind":"ios","version":"1","platform":"iOS"},
            "device":{"name":"Phone","model":"Test"},"features":[]
        }));
        let message = channel.send_framed_bytes(&hello).unwrap();
        peer.send(Message::binary(message[2..].to_vec()))
            .await
            .unwrap();
        let confirm = loop {
            let status = pair.snapshot();
            if status["state"] == "confirm" {
                break status;
            }
            assert!(!incoming.is_finished());
            sleep(Duration::from_millis(5)).await;
        };
        assert!(server.online().is_empty());
        assert_eq!(confirm["code"].as_str().unwrap().len(), 6);
        pair.request(
            &json!({"action":"answer","codeId":code,
            "requestId":confirm["requestId"],"accept":true}),
            &off,
            Some(route),
        )
        .unwrap();
        let body = peer.next().await.unwrap().unwrap().into_data();
        let frame = crate::transport::framer::encode_stream_frame(&body).unwrap();
        let messages = decode(&mut channel, &frame).unwrap();
        let ChannelMessage::Json(welcome) = &messages[0] else {
            panic!("missing welcome")
        };
        let device = parse_welcome(welcome).unwrap().device;
        assert!(server.online().contains(&device.id));
        server.disconnect(&device.id).unwrap();
        incoming.await.unwrap();
        assert!(server.online().is_empty());
    })
    .await
    .unwrap();
}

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
        true,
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
