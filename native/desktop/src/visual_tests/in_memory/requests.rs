use super::{CASES, Harness, Message, MouseButton, bounds};
use crate::host::Host;
use serde_json::json;

#[test]
fn request_groups_and_details_toggle_independently_in_a_live_pane() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![Message::User("Review".into())],
        );
        let (mut host, _commands) = Host::fixture();
        host.ready = true;
        h.update(|app, window, cx| {
            app.host = Some(host);
            app.live = Some(Default::default());
            app.sessions[0]
                .live
                .bind_test_hierarchy("test", None, false);
            app.settings.usage_local_scan = false;
            app.layout.panel_width = Some(if width > 1000. { 560. } else { 310. });
            app.open_request_panel(window, cx);
            let rows = (0..3)
                .map(|i| {
                    json!({
                        "id": format!("r{i}"), "turn": i.min(1).to_string(), "turnIndex":i.min(1)+1,
                        "turnPrompt":"Review", "prompt":"model","sentAt":1700000000000_i64,
                        "status":"done","actions":["read","reply"],"elapsed":1400,
                        "sent":[],"received":[],"tools":1,"records":5,
                        "tokens":{"cacheRead":700,"input":300,"output":50}
                    })
                })
                .collect::<Vec<_>>();
            let page =
                serde_json::from_value(json!({"source":"antigravity","more":false,"rows":rows}))
                    .unwrap();
            app.requests.receive(0, 1, Some(page));
            cx.notify();
        });
        h.draw();
        let click = |h: &mut Harness, id: &str| {
            h.window
                .simulate_click(bounds(id).unwrap().center(), MouseButton::Left);
            h.draw();
        };
        assert!(bounds("request-turn-0").is_err());
        assert!(bounds("request-turn-2").is_ok());
        click(&mut h, "request-group-0");
        assert!(bounds("request-turn-0").is_ok());
        assert!(bounds("request-turn-1").is_ok());
        click(&mut h, "request-group-1");
        assert!(bounds("request-turn-1").is_err());
        click(&mut h, "request-turn-0");
        h.read(|app, _| assert_eq!(app.requests.expanded.as_deref(), Some("r0")));
        assert!(bounds("request-detail").is_ok());
        click(&mut h, "request-turn-0");
        h.read(|app, _| assert!(app.requests.expanded.is_none()));
        assert!(bounds("request-detail").is_err());
    }
}
