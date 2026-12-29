use super::*;
use protocol::{ERR_OPERATION_RESTRICTED, ERR_REQUEST_FAILED};
use std::{
    thread,
    time::{Duration, Instant},
};

const TEST_TOKEN: &str = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";

fn recv_with_timeout(
    rx: &EventRx,
    timeout: Duration,
) -> Result<Result<String, &'static str>, &'static str> {
    let deadline = Instant::now() + timeout;
    loop {
        match rx.try_recv() {
            Ok(val) => return Ok(val),
            Err(async_channel::TryRecvError::Closed) => return Err("channel_closed"),
            Err(async_channel::TryRecvError::Empty) => {
                if Instant::now() >= deadline {
                    return Err("recv_timeout");
                }
                thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

fn assert_channel_closed_bounded(rx: &EventRx, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        match rx.try_recv() {
            Ok(_) => panic!("receiver must not emit more than one terminal event"),
            Err(async_channel::TryRecvError::Closed) => return,
            Err(async_channel::TryRecvError::Empty) => {
                assert!(
                    Instant::now() < deadline,
                    "receiver did not close after terminal event"
                );
                thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

#[test]
fn guard_debug_redacts_sensitive_content() {
    let (guard, _rx) = open("<html></html>".into(), TEST_TOKEN.to_owned()).unwrap();
    let rendered = format!("{guard:?}");
    assert!(rendered.contains("WindowGuard"));
    assert!(!rendered.contains(TEST_TOKEN));
}

#[test]
fn open_rejects_invalid_inputs_synchronously() {
    assert_eq!(
        open(String::new(), TEST_TOKEN.to_string()).unwrap_err(),
        ERR_REQUEST_FAILED
    );
    assert_eq!(
        open("<html></html>".to_string(), "short".to_string()).unwrap_err(),
        ERR_REQUEST_FAILED
    );
}

/// Opt-in renderer test exercising a real hidden Servo window with
/// a static offline parent shell + `sandbox="allow-scripts"` `srcdoc` iframe.
/// Verifies WebRTC / raw network / file picker lockdown, offline Canvas/SVG/
/// Blob preservation, bounded wait, single terminal event, and auto-close.
///
/// `cargo test --locked review_live::html_window::tests::hidden_servo_roundtrip -- --ignored`
#[test]
#[ignore = "requires the Servo renderer"]
fn hidden_servo_roundtrip_and_auto_close() {
    let child_srcdoc = r#"<!doctype html><html><head><meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; img-src data: blob:; connect-src 'none'"></head><body><canvas id="c" width="16" height="16"></canvas><input id="f" type="file"><script>
    (function () {
      var c = document.getElementById('c');
      var ctx = c.getContext('2d');
      ctx.fillStyle = '#2f8f83';
      ctx.fillRect(0, 0, 16, 16);
      var canvasOk = c.toDataURL('image/png').indexOf('data:image/png') === 0;
      var blobUrl = URL.createObjectURL(new Blob(['<svg xmlns="http://www.w3.org/2000/svg"/>'], { type: 'image/svg+xml' }));
      var blobOk = typeof blobUrl === 'string' && blobUrl.indexOf('blob:') === 0;
      URL.revokeObjectURL(blobUrl);
      var pickerBlocked = false;
      try {
        document.getElementById('f').showPicker();
      } catch (e) {
        pickerBlocked = Boolean(e && e.name === 'NotAllowedError');
      }
      window.parent.postMessage({
        channel: 'test-child',
        value: 42,
        rtcDisabled: typeof window.RTCPeerConnection === 'undefined',
        wsDisabled: typeof window.WebSocket === 'undefined',
        fsDisabled: typeof window.showOpenFilePicker === 'undefined',
        beaconDisabled: typeof navigator.sendBeacon === 'undefined',
        pickerBlocked: pickerBlocked,
        canvasOk: canvasOk,
        blobOk: blobOk
      }, '*');
    })();
    </script></body></html>"#;
    let escaped_srcdoc = child_srcdoc
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let parent_doc = format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; frame-src 'self' about:"></head><body><iframe id="card" sandbox="allow-scripts" srcdoc="{escaped_srcdoc}"></iframe><script>
        window.addEventListener('message', function(ev) {{
          var frame = document.getElementById('card');
          if (!frame || ev.source !== frame.contentWindow) return;
          if (!ev.data || ev.data.channel !== 'test-child') return;
          window.kettuHost.postMessage(JSON.stringify({{
            token: "{TEST_TOKEN}",
            data: {{
              kind: "submit",
              action: "confirm",
              state: {{
                answer: ev.data.value,
                rtcDisabled: ev.data.rtcDisabled,
                wsDisabled: ev.data.wsDisabled,
                fsDisabled: ev.data.fsDisabled,
                beaconDisabled: ev.data.beaconDisabled,
                pickerBlocked: ev.data.pickerBlocked,
                canvasOk: ev.data.canvasOk,
                blobOk: ev.data.blobOk
              }}
            }}
          }}));
        }});
        </script></body></html>"#
    );

    let (guard, rx) =
        open(parent_doc, TEST_TOKEN.to_string()).expect("hidden Servo window should start");

    let outcome = recv_with_timeout(&rx, Duration::from_secs(15))
        .expect("receiver should receive one terminal event within timeout")
        .expect("synthetic parent+iframe roundtrip should succeed");
    let parsed: serde_json::Value = serde_json::from_str(&outcome).expect("valid JSON result");
    assert_eq!(parsed["kind"], "submit");
    assert_eq!(parsed["action"], "confirm");
    assert_eq!(parsed["state"]["answer"], 42);
    assert_eq!(parsed["state"]["rtcDisabled"], true);
    assert_eq!(parsed["state"]["wsDisabled"], true);
    assert_eq!(parsed["state"]["fsDisabled"], true);
    assert_eq!(parsed["state"]["beaconDisabled"], true);
    assert_eq!(parsed["state"]["pickerBlocked"], true);
    assert_eq!(parsed["state"]["canvasOk"], true);
    assert_eq!(parsed["state"]["blobOk"], true);

    // Channel must emit at most one terminal event and close.
    assert_channel_closed_bounded(&rx, Duration::from_secs(5));

    // Worker thread must finish teardown and clean up promptly.
    assert!(
        guard.wait_closed(Duration::from_secs(10)),
        "Servo worker thread should exit after terminal event"
    );
}

/// Opt-in renderer test verifying that dropping `WindowGuard`
/// reliably stops the hidden Servo window and worker thread.
#[test]
#[ignore = "requires the Servo renderer"]
fn hidden_servo_drop_closes_worker() {
    let parent_doc =
        r#"<!doctype html><html><head><meta charset="utf-8"></head><body><p>idle</p></body></html>"#
            .to_string();
    let (guard, _rx) =
        open(parent_doc, TEST_TOKEN.to_string()).expect("hidden Servo window should start");

    let closed = guard.completion();
    drop(guard);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !closed.is_closed() {
        assert!(
            Instant::now() < deadline,
            "worker did not exit after guard drop"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

/// Opt-in renderer test verifying that a mismatched bridge token fails
/// closed with `Err("operation_restricted")` and terminates the worker.
#[test]
#[ignore = "requires the Servo renderer"]
fn hidden_servo_rejects_bad_token_and_closes() {
    let wrong_token = "0000000000000000000000000000000000000000000000000000000000000000";
    let parent_doc = format!(
        r#"<!doctype html><html><head><meta charset="utf-8"></head><body><script>
        window.kettuHost.postMessage(JSON.stringify({{
          token: "{wrong_token}",
          data: {{ kind: "submit", action: "forged", state: {{}} }}
        }}));
        </script></body></html>"#
    );

    let (guard, rx) =
        open(parent_doc, TEST_TOKEN.to_string()).expect("hidden Servo window should start");

    let outcome = recv_with_timeout(&rx, Duration::from_secs(15))
        .expect("receiver should receive terminal error within timeout");
    assert_eq!(outcome, Err(ERR_OPERATION_RESTRICTED));
    assert_channel_closed_bounded(&rx, Duration::from_secs(5));
    assert!(
        guard.wait_closed(Duration::from_secs(10)),
        "worker thread should exit after rejecting bad token"
    );
}
