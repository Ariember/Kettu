use super::*;
use serde_json::{Value, json};
use std::{
    thread,
    time::{Duration, Instant},
};

#[track_caller]
fn receive(rx: &EventRx) -> ArtifactFrameEvent {
    let deadline = Instant::now() + crate::servo_surface::STARTUP + Duration::from_secs(2);
    loop {
        match rx.try_recv() {
            Ok(event) => return event,
            Err(async_channel::TryRecvError::Closed) => panic!("artifact channel closed"),
            Err(async_channel::TryRecvError::Empty) => {
                assert!(Instant::now() < deadline, "timed out waiting for Servo");
                thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

#[test]
#[ignore = "requires the Servo renderer"]
fn hidden_servo_inline_artifact_large_page_and_modes() {
    let token = "1".repeat(protocol::BRIDGE_TOKEN_LEN);
    let doc = format!(
        r#"<!doctype html><html><body><!--{}-->
        <iframe sandbox="allow-scripts" srcdoc="<script>parent.postMessage('ready','*')</script>"></iframe>
        <script>
        const send=data=>kettuHost.postMessage(JSON.stringify({{token:'{token}',data}}));
        addEventListener('message',e=>{{ if(e.data==='ready')send({{t:'live'}}); }});
        kettuHost.addEventListener('message',e=>{{
          if(e.data.token!=='{token}')return;
          const mode=e.data.data.mode;
          if(mode==='select')send({{t:'draft',dirty:true}});
          if(mode==='comment')send({{t:'comment',body:'Hello',anchor:{{offset:4}}}});
          if(mode===null)send({{t:'closed'}});
        }});
        </script></body></html>"#,
        "x".repeat(3 * 1024 * 1024),
    );
    let (window, events) = open(doc, token, Surface::default()).unwrap();
    assert_eq!(receive(&events), ArtifactFrameEvent::Live);
    assert!(window.set_zoom(125));
    assert!(window.tell(&json!({"t":"mode", "mode":"select"})));
    assert_eq!(receive(&events), ArtifactFrameEvent::Draft(true));
    assert!(window.show_offscreen());
    assert!(window.tell(&json!({"t":"mode", "mode":"comment"})));
    assert_eq!(
        receive(&events),
        ArtifactFrameEvent::Comment {
            body: "Hello".into(),
            anchor: json!({"offset": 4}),
        }
    );
    assert!(window.tell(&json!({"t":"mode", "mode":null})));
    assert_eq!(receive(&events), ArtifactFrameEvent::Closed);
}

#[test]
#[ignore = "requires the Servo renderer and repository Node dependencies"]
fn hidden_servo_artifact_interaction() {
    // Use the actual TypeScript shell, CSP, sandbox and message ports. Neither the
    // test page nor its driver sends any synthetic events to the native bridge.
    let fixture = std::process::Command::new("node")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "preview/live-artifact-frame.test.mjs",
            "--inline-browser-fixture",
        ])
        .output()
        .expect("run the artifact shell builder");
    assert!(fixture.status.success(), "artifact shell builder failed");
    let mut data: Value = serde_json::from_slice(&fixture.stdout).expect("read the test shell");
    let offset = data["offset"].as_u64().unwrap();
    let (window, events) = open(
        data["document"].take().as_str().unwrap().to_owned(),
        data["bridgeToken"].take().as_str().unwrap().to_owned(),
        Surface::default(),
    )
    .unwrap();
    assert!(window.show_offscreen());
    assert_eq!(receive(&events), ArtifactFrameEvent::Live);
    for mode in ["comment", "select"] {
        if mode == "select" {
            assert!(window.tell(&json!({"t":"mode", "mode":null})));
        }
        assert!(window.tell(&json!({"t":"mode","mode":mode})));
        assert_eq!(
            receive(&events),
            ArtifactFrameEvent::Select {
                selection: json!({"tag":"h1", "text":"Old heading", "src":offset}),
            }
        );
    }
    assert_eq!(receive(&events), ArtifactFrameEvent::Draft(true));
    let edit = ArtifactFrameEvent::EditElement {
        path: "index.html".into(),
        offset,
        style: Value::Null,
        text: Some("New heading".into()),
    };
    assert_eq!(receive(&events), edit);
    assert!(window.tell(&json!({"t":"result","error":"Conflict"})));
    assert_eq!(receive(&events), edit);
    assert!(window.tell(&json!({"t":"result","error":null})));
    assert_eq!(receive(&events), ArtifactFrameEvent::Draft(false));
}

#[test]
#[ignore = "requires the Servo renderer"]
fn hidden_servo_artifact_thumbnail_accepts_large_page() {
    let html = format!(
        "<!doctype html><body style='background:#126b64'><!--{}--></body>",
        "x".repeat(3 * 1024 * 1024),
    );
    let capture = capture_png(html, 640, 400, false).unwrap();
    assert_eq!((capture.width, capture.height), (640, 400));
}
