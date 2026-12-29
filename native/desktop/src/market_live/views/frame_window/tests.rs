use super::*;
use serde_json::{Value, json};
use std::{
    thread,
    time::{Duration, Instant},
};

fn build_test_shell_document(bridge_token: &str, inner_html: &str, trigger_flood: bool) -> String {
    let inner_doc = format!(
        concat!(
            "<!doctype html><html><head><meta charset=\"utf-8\">",
            "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; script-src 'unsafe-inline' data:; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:; connect-src 'none'; worker-src 'none'; child-src 'none'; frame-src 'none'; object-src 'none'; manifest-src 'none'; form-action 'none'; base-uri 'none'\">",
            "<script>(function(){{",
            "var host=window.parent,port=null,unsent=[],onMsg=null;",
            "function say(m){{if(port)port.postMessage(m);else unsent.push(m);}}",
            "window.kettu={{",
            "  postMessage:function(v){{say({{t:'message',json:JSON.stringify(v)}});}},",
            "  onMessage:function(fn){{onMsg=fn;}}",
            "}};",
            "window.addEventListener('message',function(ev){{",
            "  if(port||ev.source!==host)return;",
            "  if(!ev.data||ev.data.t!=='kettu:frame:port'||!ev.ports||!ev.ports[0])return;",
            "  port=ev.ports[0];",
            "  port.onmessage=function(me){{",
            "    var d=me.data;if(!d)return;",
            "    if(d.t==='ping')return say({{t:'pong'}});",
            "    if(d.t==='message'&&onMsg)onMsg(JSON.parse(d.json));",
            "  }};",
            "  for(var i=0;i<unsent.length;i++)port.postMessage(unsent[i]);",
            "  unsent=[];",
            "}},true);",
            "host.postMessage({{t:'kettu:frame:ready'}},'*');",
            "}})();</script></head><body>{inner_html}</body></html>"
        ),
        inner_html = inner_html
    );
    let inner_json = serde_json::to_string(&inner_doc)
        .expect("serialize inner doc")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026");
    let flood_flag = if trigger_flood { "true" } else { "false" };
    format!(
        concat!(
            "<!doctype html><html><head><meta charset=\"utf-8\">",
            "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; script-src 'unsafe-inline' data:; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:; connect-src 'none'; worker-src 'none'; object-src 'none'; manifest-src 'none'; form-action 'none'; base-uri 'none'\">",
            "</head><body><iframe id=\"f\" sandbox=\"allow-scripts\"></iframe><script>",
            "(function(){{",
            "var TOKEN={token_json};",
            "var DOC={inner_json};",
            "var FLOOD={flood_flag};",
            "var f=document.getElementById('f'),port=null,stopped=false,count=0;",
            "function sendHost(data){{window.kettuHost.postMessage(JSON.stringify({{token:TOKEN,data:data}}));}}",
            "window.addEventListener('message',function(ev){{",
            "  if(stopped||ev.source!==f.contentWindow)return;",
            "  if(ev.data&&ev.data.t==='kettu:frame:ready'&&!port){{",
            "    var ch=new MessageChannel();port=ch.port1;",
            "    port.onmessage=function(me){{",
            "      if(stopped||!me.data)return;",
            "      if(FLOOD&&++count>200){{stopped=true;f.srcdoc='';sendHost({{t:'stopped',why:'flood'}});return;}}",
            "      if(me.data.t==='message')sendHost({{t:'message',json:me.data.json,clicked:false}});",
            "    }};",
            "    f.contentWindow.postMessage({{t:'kettu:frame:port'}},'*',[ch.port2]);",
            "    sendHost({{t:'live'}});",
            "  }}",
            "}});",
            "window.kettuHost.addEventListener('message',function(ev){{",
            "  var env=typeof ev.data==='string'?JSON.parse(ev.data):ev.data;",
            "  if(!env||env.token!==TOKEN||!env.data)return;",
            "  if(port&&env.data.t==='message')port.postMessage(env.data);",
            "}});",
            "f.srcdoc=DOC;",
            "}})();</script></body></html>"
        ),
        token_json = serde_json::to_string(bridge_token).expect("serialize token"),
        inner_json = inner_json,
        flood_flag = flood_flag
    )
}

fn recv_event(rx: &EventRx, timeout: Duration) -> FrameWindowEvent {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(ev) = rx.try_recv() {
            return ev;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for Servo frame event"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

// Exercise large documents, concurrent renderers and isolated reloads.
#[test]
#[ignore = "requires the Servo renderer"]
fn servo_large_3mb_page_roundtrip_reload_and_multi_instance() {
    let token1 = "1111111111111111111111111111111111111111111111111111111111111111";
    let token2 = "2222222222222222222222222222222222222222222222222222222222222222";
    let token2_reloaded = "3333333333333333333333333333333333333333333333333333333333333333";

    // Build a > 3.2 MiB plugin HTML page with an inline data: script and round-trip call handler.
    let large_padding = "X".repeat(3 * 1024 * 1024 + 256 * 1024);
    let inner_large = format!(
        concat!(
            "<div id=\"blob\" style=\"display:none\">{pad}</div>",
            "<script src=\"data:text/javascript,window.__dataScriptOk=true;\"></script>",
            "<script>",
            "var len=document.getElementById('blob').textContent.length;",
            "window.kettu.onMessage(function(msg){{",
            "  window.kettu.postMessage({{op:'pong',echo:msg.token,bytes:len,dataScript:window.__dataScriptOk===true}});",
            "}});",
            "window.kettu.postMessage({{op:'ping',bytes:len,dataScript:window.__dataScriptOk===true}});",
            "</script>"
        ),
        pad = large_padding
    );
    let doc1 = build_test_shell_document(token1, &inner_large, false);
    assert!(
        doc1.len() > 3 * 1024 * 1024,
        "test document must exceed 3 MiB"
    );

    let (guard1, rx1) =
        open(doc1, token1.into(), Surface::default()).expect("open hidden 3MB Servo window #1");

    assert_eq!(
        recv_event(&rx1, Duration::from_secs(20)),
        FrameWindowEvent::Live
    );
    let ping_ev = recv_event(&rx1, Duration::from_secs(10));
    match ping_ev {
        FrameWindowEvent::Say { json, .. } => {
            let v: Value = serde_json::from_str(&json).expect("valid ping json");
            assert_eq!(v["op"], "ping");
            assert!(
                v["bytes"].as_u64().unwrap_or(0) >= 3 * 1024 * 1024,
                "expected >= 3 MiB payload inside renderer, got {v}"
            );
            assert_eq!(v["dataScript"], true);
        }
        other => panic!("expected Say(ping) from 3MB page, got {other:?}"),
    }

    assert!(guard1.tell(&json!({
        "t": "message",
        "json": "{\"token\":\"ack-3mb-1\"}"
    })));
    let pong_ev = recv_event(&rx1, Duration::from_secs(10));
    match pong_ev {
        FrameWindowEvent::Say { json, .. } => {
            let v: Value = serde_json::from_str(&json).expect("valid pong json");
            assert_eq!(v["op"], "pong");
            assert_eq!(v["echo"], "ack-3mb-1");
            assert!(v["bytes"].as_u64().unwrap_or(0) >= 3 * 1024 * 1024);
            assert_eq!(v["dataScript"], true);
        }
        other => panic!("expected Say(pong) from 3MB page, got {other:?}"),
    }

    // Open a second concurrent hidden Servo window while window #1 stays live,
    // trigger a flood stop, verify window #2 stays open, then reload in-place.
    let inner_flood = "<script>for(var i=0;i<220;i++)window.kettu.postMessage({n:i});</script>";
    let doc2_flood = build_test_shell_document(token2, inner_flood, true);
    let (guard2, rx2) = open(doc2_flood, token2.into(), Surface::default())
        .expect("open concurrent hidden Servo window #2");

    let mut saw_stopped = false;
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        match recv_event(&rx2, Duration::from_secs(10)) {
            FrameWindowEvent::Stopped { reason } => {
                assert_eq!(reason, "flood");
                saw_stopped = true;
                break;
            }
            FrameWindowEvent::Live | FrameWindowEvent::Say { .. } => continue,
            other => panic!("unexpected event before Stopped on window #2: {other:?}"),
        }
    }
    assert!(saw_stopped, "expected Stopped(flood) from window #2");

    // Reload window #2 in-place with a brand new token and verify fresh Live + call round-trip.
    let inner_reloaded = concat!(
        "<script>",
        "window.kettu.onMessage(function(m){window.kettu.postMessage({op:'reloaded_pong',echo:m.echo});});",
        "window.kettu.postMessage({op:'reloaded_ready'});",
        "</script>"
    );
    let doc2_reloaded = build_test_shell_document(token2_reloaded, inner_reloaded, false);
    let old = guard2;
    let (guard2, rx2) = open(doc2_reloaded, token2_reloaded.into(), old.surface()).unwrap();
    old.request_stop();
    assert!(old.wait_closed(Duration::from_secs(10)));
    assert!(!old.tell(&json!({"t": "message", "json": "{}"})));

    let mut saw_reloaded_live = false;
    let mut saw_reloaded_ready = false;
    let reload_deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < reload_deadline && (!saw_reloaded_live || !saw_reloaded_ready) {
        match recv_event(&rx2, Duration::from_secs(10)) {
            FrameWindowEvent::Live => saw_reloaded_live = true,
            FrameWindowEvent::Say { json, .. } => {
                if let Ok(v) = serde_json::from_str::<Value>(&json)
                    && v["op"] == "reloaded_ready"
                {
                    saw_reloaded_ready = true;
                }
            }
            FrameWindowEvent::Closed | FrameWindowEvent::Error(_) => {
                panic!("window #2 closed unexpectedly during in-place reload");
            }
            _ => {}
        }
    }
    assert!(saw_reloaded_live && saw_reloaded_ready);

    assert!(guard2.tell(&json!({
        "t": "message",
        "json": "{\"echo\":\"after-reload\"}"
    })));
    match recv_event(&rx2, Duration::from_secs(10)) {
        FrameWindowEvent::Say { json, .. } => {
            let v: Value = serde_json::from_str(&json).expect("valid reloaded pong json");
            assert_eq!(v["op"], "reloaded_pong");
            assert_eq!(v["echo"], "after-reload");
        }
        other => panic!("expected Say(reloaded_pong), got {other:?}"),
    }

    // Confirm window #1 is STILL alive and responsive alongside window #2.
    assert!(guard1.tell(&json!({
        "t": "message",
        "json": "{\"token\":\"still-alive-1\"}"
    })));
    match recv_event(&rx1, Duration::from_secs(10)) {
        FrameWindowEvent::Say { json, .. } => {
            let v: Value = serde_json::from_str(&json).expect("valid second pong from #1");
            assert_eq!(v["op"], "pong");
            assert_eq!(v["echo"], "still-alive-1");
        }
        other => panic!("expected window #1 to stay alive concurrently, got {other:?}"),
    }

    guard1.request_stop();
    guard2.request_stop();
    assert!(guard1.wait_closed(Duration::from_secs(10)));
    assert!(guard2.wait_closed(Duration::from_secs(10)));
}
