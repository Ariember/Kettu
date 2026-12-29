use super::*;
use crate::browser_live::fixture::Server;
use crate::{base64::decode_base64, host::Request};
use std::collections::HashMap;

#[test]
#[ignore = "requires the Servo renderer, Node dependencies and loopback access"]
fn builtin_browser_servo_tools_roundtrip() {
    let result = std::process::Command::new("node")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .arg("preview/check-browser-servo.mjs")
        .arg(std::env::current_exe().unwrap())
        .status()
        .expect("run the browser tool fixture");
    assert!(result.success(), "browser tool fixture failed");
}

// The scripted and opt-in live checks provide a pipe. This test starts no agent.
#[test]
#[ignore = "Servo pipe for the browser fixtures"]
fn browser_agent_pipe() {
    if std::env::var_os("KETTU_BROWSER_TEST_PIPE").is_none() {
        return;
    }
    let (tx, rx) = async_channel::bounded::<CommandLine>(128);
    let replies = thread::spawn(move || {
        while let Ok(reply) = rx.recv_blocking() {
            println!("KETTU_REPLY {}", serde_json::to_string(&reply).unwrap());
        }
    });
    let mut tabs = HashMap::new();
    for line in std::io::stdin().lines() {
        let mut frame: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let row = frame["id"].as_u64().unwrap() as usize;
        let data = frame["data"].take();
        let generation = data["generation"].as_u64().unwrap();
        let key = (row, generation);
        match data["op"].as_str() {
            Some("create") => {
                let tab = Tab::open(tx.downgrade(), row, generation, &data).unwrap();
                assert!(tabs.insert(key, tab).is_none());
            }
            Some("close") => {
                tabs.remove(&key);
            }
            _ => assert!(tabs[&key].send(data)),
        }
    }
    drop(tabs);
    drop(tx);
    replies.join().unwrap();
}

#[test]
fn builtin_browser_limits_navigation_to_web_origins_without_credentials() {
    assert_eq!(
        origin("http://localhost:5173/test").as_deref(),
        Some("http://localhost:5173")
    );
    assert_eq!(
        origin("https://EXAMPLE.org:443/p?q=1").as_deref(),
        Some("https://example.org")
    );
    for url in [
        "javascript:alert(0)",
        "data:text/html,hi",
        "file:///C:/temp",
        "about:blank",
        "https://user@example.org",
        "http://:password@example.org",
    ] {
        assert_eq!(origin(url), None);
    }
}

#[test]
fn builtin_browser_omits_headers_request_bodies_and_credentials() {
    let url = "https://example.org/form";
    let event = request_event("12", 3, url.into(), "POST".into()).unwrap();
    assert_eq!(
        event,
        json!({
            "requestId":"12", "loaderId":"3", "frameId":"main", "request":{"url":url,"method":"POST"}
        })
    );
    assert!(request_event("13", 3, "https://user@example.org/".into(), "GET".into()).is_none());
}

#[test]
fn mailbox_overflow_stops_the_tab_instead_of_losing_an_ownership_change() {
    let (tx, _rx) = mpsc::sync_channel(1);
    let inbox = Inbox {
        tx,
        stopped: AtomicBool::new(false),
        overflow: AtomicBool::new(false),
    };
    assert!(inbox.post(Incoming::Page(Event::Ready)));
    assert!(!inbox.post(Incoming::Host(json!({"op":"ownership","shared":false}))));
    assert_eq!(inbox.check(), Err(Failure::Closed));
}

struct Fixture {
    _host: async_channel::Sender<CommandLine>,
    replies: async_channel::Receiver<CommandLine>,
    tab: Tab,
    row: usize,
    generation: u64,
    seq: u64,
    events: Vec<Value>,
}

impl Fixture {
    fn open(row: usize, generation: u64) -> Self {
        let (tx, rx) = async_channel::bounded(128);
        let tab = Tab::open(
            tx.downgrade(),
            row,
            generation,
            &json!({"seq":1,"private":true}),
        )
        .unwrap();
        let mut fixture = Self {
            _host: tx,
            replies: rx,
            tab,
            row,
            generation,
            seq: 1,
            events: Vec::new(),
        };
        assert!(fixture.reply()["error"].is_null());
        fixture
    }

    fn reply(&mut self) -> Value {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            assert!(Instant::now() < deadline, "timeout on command {}", self.seq);
            if let Ok(cmd) = self.replies.try_recv() {
                let Request::Service { data, .. } = cmd.request else {
                    panic!()
                };
                assert_eq!(cmd.id, self.row);
                assert_eq!(data["generation"], self.generation);
                assert_eq!(data["action"], "builtinReply");
                assert_ne!(data["seq"], 0, "renderer unexpectedly stopped");
                if data["seq"] == self.seq {
                    return data;
                }
                self.events.push(data);
            } else {
                thread::sleep(Duration::from_millis(5));
            }
        }
    }

    fn request(&mut self, mut data: Value) -> Value {
        self.seq += 1;
        data["seq"] = json!(self.seq);
        assert!(self.tab.send(data));
        self.reply()
    }

    fn own(&self, shared: bool) {
        assert!(
            self.tab
                .send(json!({"op":"ownership","shared":shared,"agent":shared}))
        );
    }

    fn cdp(&mut self, method: &str, params: Value) -> Value {
        let mut reply = self.request(json!({"op":"cdp","method":method,"params":params}));
        assert!(
            reply["error"].is_null(),
            "{method} failed: {}",
            reply["error"]
        );
        reply["value"].take()
    }

    fn eval(&mut self, expression: &str) -> Value {
        self.cdp(
            "Runtime.evaluate",
            json!({"expression":expression,"returnByValue":true}),
        )["result"]["value"]
            .take()
    }
}

const HTML: &str = r#"<!doctype html><title>Test</title><label>Message<input></label>
                            <button onclick="document.title=document.querySelector('input').value">Save</button>
                            <input type="password" value="not-in-outline"><button hidden>Hidden</button>
                            <div style="height:700px;background:red"></div>
                            <div style="height:700px;background:blue"></div><p>Bottom</p>"#;

#[test]
#[ignore = "requires the Servo renderer and loopback access"]
fn builtin_browser_servo_smoke() {
    let server = Server::start(HTML.into()).unwrap();
    let mut tabs = Vec::new();
    for (row, generation) in [(1, 1), (2, 2), (1, 3)] {
        let mut tab = Fixture::open(row, generation);
        assert_eq!(
            tab.request(json!({"op":"cdp","method":"Page.enable"}))["error"],
            "not_allowed"
        );
        tab.own(true);
        tab.cdp("Page.enable", json!({}));
        let location = tab.request(json!({"op":"navigate","url":server.url}));
        assert_eq!(location["url"], server.url);
        assert_eq!(location["loading"], false);
        assert!(
            tab.events.iter().any(|event| {
                event["method"] == "Network.requestWillBeSent"
                    && event["value"]["request"] == json!({"method":"GET", "url":server.url})
            }),
            "only the request method and URL should reach the host"
        );
        tab.eval("console.warn('fixture warning'); true");
        for method in [
            "DOM.setFileInputFiles",
            "Network.getAllCookies",
            "Browser.close",
            "Target.createTarget",
        ] {
            assert_eq!(
                tab.request(json!({"op":"cdp","method":method}))["error"],
                "not_allowed"
            );
        }
        let tree = tab.cdp("Accessibility.getFullAXTree", json!({"frameId":"main"}));
        assert!(tab.events.iter().any(|event| {
            event["method"] == "Runtime.consoleAPICalled"
                && event["value"]["type"] == "warning"
                && event["value"]["args"][0]["value"]
                    .as_str()
                    .is_some_and(|s| s.contains("fixture warning"))
        }));
        let outline = tree.to_string();
        assert!(!outline.contains("not-in-outline") && !outline.contains("Hidden"));
        let nodes = tree["nodes"].as_array().unwrap();
        let backend = |name: &str, role: &str| {
            nodes
                .iter()
                .find(|n| n["name"]["value"] == name && n["role"]["value"] == role)
                .unwrap()["backendDOMNodeId"]
                .as_f64()
                .unwrap() as u64
        };
        let input = backend("Message", "textbox");
        let button = backend("Save", "button");
        let empty = tab.cdp(
            "Runtime.evaluate",
            json!({"expression":"localStorage.getItem('test')"}),
        );
        assert_eq!(empty["result"]["subtype"], "null");
        assert_eq!(
            tab.eval("localStorage.setItem('test','value'); localStorage.getItem('test')"),
            "value"
        );
        tab.cdp("DOM.focus", json!({"backendNodeId":input}));
        tab.cdp("Input.insertText", json!({"text":"Kettu"}));
        let object = tab.cdp("DOM.resolveNode", json!({"backendNodeId":button}));
        let result = tab.cdp("Runtime.callFunctionOn", json!({
            "objectId":object["object"]["objectId"],
            "functionDeclaration":"function(){const r=this.getBoundingClientRect(); return [r.x+r.width/2,r.y+r.height/2]}",
            "returnByValue":true
        }));
        let point = &result["result"]["value"];
        for (kind, buttons) in [("mouseMoved", 0), ("mousePressed", 1), ("mouseReleased", 0)] {
            tab.cdp("Input.dispatchMouseEvent", json!({
                "type":kind,"x":point[0],"y":point[1],"button":"left","buttons":buttons,"clickCount":1
            }));
        }
        let global = tab.cdp("Runtime.evaluate", json!({"expression":"globalThis"}));
        let object_id = &global["result"]["objectId"];
        let title = tab.cdp("Runtime.callFunctionOn", json!({
            "objectId":object_id, "awaitPromise":true, "returnByValue":true,
            "functionDeclaration":"async () => {await new Promise(ok => setTimeout(ok, 50)); return document.title}"
        }));
        assert_eq!(title["result"]["value"], "Kettu");
        let rejection = tab.cdp(
            "Runtime.callFunctionOn",
            json!({
                "objectId":object_id, "awaitPromise":true,
                "functionDeclaration":"async () => {throw new Error('rejected')}"
            }),
        );
        assert!(
            rejection["exceptionDetails"]["exception"]["description"]
                .as_str()
                .unwrap()
                .contains("rejected")
        );
        let image = tab.cdp(
            "Page.captureScreenshot",
            json!({"format":"jpeg","quality":85}),
        );
        let jpeg = decode_base64(image["data"].as_str().unwrap(), MAX_REPLY).unwrap();
        assert_eq!(&jpeg[..2], &[0xff, 0xd8]);
        assert!(image::load_from_memory(&jpeg).unwrap().width() > 100);
        if generation == 1 {
            let before = tab.eval("window.scrollTo(0, 100); window.scrollY");
            let image = tab.cdp(
                "Page.captureScreenshot",
                json!({
                    "format":"jpeg","quality":85,"captureBeyondViewport":true,
                    "clip":{"x":0,"y":0,"width":400,"height":1400,"scale":0.5}
                }),
            );
            let bytes = decode_base64(image["data"].as_str().unwrap(), MAX_REPLY).unwrap();
            let full = image::load_from_memory(&bytes).unwrap().into_rgb8();
            assert_eq!((full.width(), full.height()), (200, 700));
            assert!(full.get_pixel(80, 100)[0] > 200 && full.get_pixel(80, 100)[2] < 50);
            assert!(full.get_pixel(80, 500)[2] > 200 && full.get_pixel(80, 500)[0] < 50);
            assert_eq!(tab.eval("window.scrollY"), before);
        }
        tab.eval(
            "document.querySelector('button').replaceWith(document.createElement('button')); true",
        );
        assert_eq!(
            tab.request(
                json!({"op":"cdp","method":"DOM.resolveNode","params":{"backendNodeId":button}})
            )["error"],
            "stale_ref"
        );
        if generation == 1 {
            let next = format!("{}second", server.url);
            assert_eq!(
                tab.request(json!({"op":"navigate","url":next}))["url"],
                next
            );
            assert_eq!(tab.request(json!({"op":"back"}))["url"], server.url);
            assert_eq!(tab.request(json!({"op":"forward"}))["url"], next);
            assert_eq!(tab.request(json!({"op":"reload"}))["url"], next);
        }
        for shared in [true, false] {
            assert!(
                tab.tab
                    .send(json!({"op":"ownership","shared":shared,"agent":false}))
            );
            let request = json!({"op":"cdp","method":"Runtime.evaluate","params":{"expression":"document.title"}});
            assert_eq!(tab.request(request)["error"], "not_allowed");
        }
        tabs.push(tab);
    }
    let first = tabs.remove(0);
    let pending = Arc::downgrade(&first.tab.inbox);
    drop(first);
    let last = tabs.last_mut().unwrap();
    last.own(true);
    last.cdp("Page.enable", json!({}));
    assert_eq!(last.eval("document.title"), "Kettu");
    let deadline = Instant::now() + Duration::from_secs(10);
    while pending.upgrade().is_some() {
        assert!(
            Instant::now() < deadline,
            "the closed tab still owns its renderer"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
#[ignore = "requires the Servo renderer and loopback access"]
fn builtin_browser_servo_redirects_and_network_failures() {
    let server = Server::start(HTML.into()).unwrap();
    let mut tab = Fixture::open(1, 1);
    tab.own(true);
    tab.cdp("Page.enable", json!({}));
    let navigate = |tab: &mut Fixture, path: &str| {
        tab.request(json!({"op":"navigate", "url":format!("{}{path}",server.url)}))
    };
    let reply = navigate(&mut tab, "redirect");
    assert_eq!(reply["url"], format!("{}target", server.url));
    assert_eq!(reply["title"], "Test");
    assert_eq!(reply["loading"], false);
    let request = |path: &str| {
        let url = format!("{}{path}", server.url);
        tab.events
            .iter()
            .find(|e| {
                e["method"] == "Network.requestWillBeSent" && e["value"]["request"]["url"] == url
            })
            .unwrap()["value"]["requestId"]
            .clone()
    };
    for (path, status, bytes) in [("redirect", 302, 0), ("target", 200, HTML.len())] {
        let id = request(path);
        assert!(
            tab.events
                .iter()
                .any(|e| e["method"] == "Network.responseReceived"
                    && e["value"]["requestId"] == id
                    && e["value"]["response"]["status"] == status)
        );
        assert!(
            tab.events
                .iter()
                .any(|e| e["method"] == "Network.loadingFinished"
                    && e["value"]["requestId"] == id
                    && e["value"]["encodedDataLength"] == bytes)
        );
    }
    let blocked = navigate(&mut tab, "cross");
    assert_eq!(blocked["error"], "navigation_failed");
    assert_eq!(blocked["blocked"], true);
    let other = Server::start(HTML.into()).unwrap();
    for path in ["empty", "reset"] {
        let reply = tab.request(json!({"op":"navigate", "url":format!("{}{path}",other.url)}));
        assert_eq!(reply["error"], "navigation_failed");
        assert_eq!(reply["loading"], false);
        assert_eq!(tab.eval("location.href"), format!("{}target", server.url));
        assert_eq!(tab.request(json!({"op":"reload"}))["title"], "Test");
    }
    assert_eq!(
        navigate(&mut tab, "disconnect")["error"],
        "navigation_failed"
    );
    assert!(
        tab.events
            .iter()
            .any(|e| e["method"] == "Network.loadingFailed")
    );
    assert_eq!(navigate(&mut tab, "recovered")["title"], "Test");
    assert!(!server.forbidden.load(Ordering::Acquire));
}
