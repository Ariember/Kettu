//! Sent-message controls through the live thread and native pointer dispatch.
use super::{CASES, Harness, MouseButton, bounds, host::Request, thread_images::connect};
use serde_json::json;

#[test]
fn cancelled_edit_follows_the_last_turn_and_steering_keeps_the_original_target() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let anchor = "a".repeat(64);
        let (requests, epoch) = connect(
            &mut h,
            json!([
                {"kind":"user", "anchor":anchor, "text":"Check the main branch",
                 "turnEnd":{"stopReason":"cancelled","durationMs":900}},
                {"kind":"user", "anchor":"b".repeat(64), "text":"Keep the changes", "steered":true,
                 "at":1_700_000_000_000_i64, "deviceName":"iPad Pro", "noEdit":true}
            ]),
        );
        let edit = bounds("cancelled-edit").unwrap();
        assert!(bounds("message-action-0-1").is_err());
        let steered = bounds("steered-edit").unwrap();
        h.window.simulate_mouse_move(steered.center());
        h.draw();
        let device = bounds("sent-device").unwrap();
        let time = bounds("sent-time").unwrap();
        assert!(device.right() <= time.left() && time.right() <= steered.left());
        h.window.simulate_click(steered.center(), MouseButton::Left);
        h.draw();
        let inspections = || {
            std::iter::from_fn(|| requests.try_recv().ok())
                .filter_map(|line| match line.request {
                    Request::Service {
                        service: "rewind",
                        data,
                        ..
                    } if data["action"] == "inspect" => Some(data),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert!(inspections().is_empty());
        h.window.simulate_click(edit.center(), MouseButton::Left);
        h.draw();
        assert_eq!(inspections(), [json!({"action":"inspect","anchor":anchor})]);
        h.update(|app, window, cx| {
            app.fixture_update(
                json!({
                    "op":"thread","id":0,"epoch":epoch,"from":2,
                    "messages":[{"kind":"user","anchor":"c".repeat(64),"text":"Continue"}],
                    "info":{"status":"ready","model":"Codex"},"running":false,
                    "more":false,"queue":[],"paused":false
                }),
                window,
                cx,
            );
            cx.notify();
        });
        h.draw();
        assert!(bounds("cancelled-edit").is_err());
        assert!(bounds("message-action-0-1").is_ok());
    }
}
