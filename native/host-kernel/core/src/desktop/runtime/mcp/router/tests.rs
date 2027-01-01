use super::*;
use std::fs;
use std::io::{BufRead, Write};

#[test]
#[ignore]
fn stdio_fixture() {
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout).unwrap();
    let mut calls = 0;
    for line in std::io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let result = match request["method"].as_str().unwrap() {
            "initialize" => json!({"protocolVersion":"2025-11-25","capabilities":{"tools":{}},
                "serverInfo":{"name":"fixture","version":"1"}}),
            "notifications/initialized" => continue,
            "tools/list" if request["params"]["cursor"] == "page2" => {
                json!({"tools":[{"name":"info"}]})
            }
            "tools/list" => {
                json!({"tools":[{"name":"show"},{"name":"remove"}],"nextCursor":"page2"})
            }
            "tools/call" => {
                calls += 1;
                json!({"content":[], "structuredContent":{
                    "count":calls, "pid":std::process::id(), "upstreamId":request["id"],
                    "cwd":std::env::current_dir().unwrap(),
                }})
            }
            _ => panic!("unexpected request"),
        };
        writeln!(
            stdout,
            "{}",
            json!({"jsonrpc":"2.0","id":request["id"],"result":result})
        )
        .unwrap();
        stdout.flush().unwrap();
    }
}

fn settings(profile: &Path, mode: &str, off: &[&str], on: bool) {
    let server = json!({
        "id":"manual:demo","source":"manual","on":on,"agents":"all","name":"demo",
        "run":{"mode":mode,"startSeconds":5}, "toolsOff":off,
        "spec":{"type":"stdio","command":std::env::current_exe().unwrap(),
            "args":["--exact","desktop::runtime::mcp::router::tests::stdio_fixture","--ignored","--nocapture"],"env":[]},
    });
    let root = json!({"version":1,"marketplace":{"mcp":[server]}});
    fs::write(profile.join("settings.json"), root.to_string()).unwrap();
}

struct Client {
    entry: Value,
    routes: Routes,
    client: reqwest::blocking::Client,
}

impl Client {
    fn new(pool: &Pool, profile: &Path, folder: &Path, session: &str) -> Self {
        let mut entries = super::super::servers(profile, &json!({}), "codex", folder).unwrap();
        let routes = pool.bind(profile, "codex", folder, &mut entries).unwrap();
        routes.activate(session, folder).unwrap();
        let entry = entries.pop().unwrap();
        assert_eq!(entry["type"], "http");
        assert!(entry.get("command").is_none() && entry.get("_route").is_none());
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();
        Self {
            entry,
            routes,
            client,
        }
    }

    fn rpc(&self, method: &str, params: Value) -> Value {
        let msg = json!({"jsonrpc":"2.0","id":42,"method":method,"params":params});
        let reply: Value = self
            .client
            .post(self.entry["url"].as_str().unwrap())
            .header("Accept", "application/json")
            .header(
                "Authorization",
                self.entry["headers"][0]["value"].as_str().unwrap(),
            )
            .json(&msg)
            .send()
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .unwrap();
        assert_eq!(reply["id"], 42);
        reply
    }

    fn call(&self) -> Value {
        let reply = self.rpc("tools/call", json!({"name":"show"}));
        assert!(reply.get("error").is_none(), "{reply}");
        reply["result"]["structuredContent"].clone()
    }
}

#[test]
fn folder_clients_share_process_but_not_grants_and_switches_apply_live() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path();
    let project = profile.join("a");
    let other = profile.join("b");
    fs::create_dir(&project).unwrap();
    fs::create_dir(&other).unwrap();
    let pool = Pool::default();
    settings(profile, "folder", &["remove"], true);
    let a = Client::new(&pool, profile, &project, "first");
    let b = Client::new(&pool, profile, &project, "second");
    let c = Client::new(&pool, profile, &other, "third");
    assert!(pool.workers.lock().unwrap().is_empty());
    let refused = a
        .client
        .post(a.entry["url"].as_str().unwrap())
        .header(
            "Authorization",
            b.entry["headers"][0]["value"].as_str().unwrap(),
        )
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))
        .send()
        .unwrap();
    assert_eq!(refused.status().as_u16(), 401);
    assert!(pool.workers.lock().unwrap().is_empty());
    let init = a.rpc("initialize", json!({"protocolVersion":"2025-06-18"}));
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    let list = a.rpc("tools/list", json!({}));
    assert_eq!(
        list["result"],
        json!({"tools":[{"name":"show"}],"nextCursor":"page2"})
    );
    let blocked = b.rpc("tools/call", json!({"name":"remove"}));
    assert_eq!(blocked["error"]["code"], -32602);
    let first = a.call();
    assert_eq!(first["count"], 1);
    let second = b.call();
    assert_eq!(second["count"], 2);
    assert_eq!(first["pid"], second["pid"]);
    assert_ne!(first["upstreamId"], second["upstreamId"]);
    let third = c.call();
    assert_ne!(third["pid"], second["pid"]);
    assert_eq!(third["count"], 1);
    let market = |data| crate::desktop::market::service(profile, &json!({}), &data);
    let detail = market(json!({"action":"servers.detail","serverId":"manual:demo"})).unwrap();
    assert_eq!(detail["status"]["runState"], "running");
    assert_eq!(detail["status"]["instances"], 2);
    let rows = detail["instances"].as_array().unwrap();
    let row = rows.iter().find(|row| row["folderLabel"] == "b").unwrap();
    assert_eq!(row["sharing"], "folder");
    assert!(row["lastCallAt"].is_number());
    let stop =
        json!({"action":"servers.stop","serverId":"manual:demo","instanceHandle":row["handle"]});
    let after_stop = market(stop.clone()).unwrap();
    assert_eq!(after_stop["status"]["instances"], 1);
    assert_eq!(market(stop), Err("not_found"));
    assert_eq!(c.call()["count"], 1);
    a.routes.cancel();
    settings(profile, "folder", &["show"], true);
    assert_eq!(
        b.rpc("tools/call", json!({"name":"show"}))["error"]["code"],
        -32602
    );
    assert_eq!(
        b.rpc("tools/list", json!({}))["result"]["tools"],
        json!([{"name":"remove"}])
    );
    settings(profile, "folder", &[], false);
    assert!(b.rpc("tools/list", json!({})).get("error").is_some());
}

#[test]
fn checks_inspect_all_pages_and_reconnect_is_bound_to_authorized_session() {
    use crate::desktop::market::check_mcp;
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path();
    let pool = Pool::default();
    settings(profile, "session", &["remove"], true);
    let check = json!({"action":"servers.check","serverId":"manual:demo"});
    let result = check_mcp(profile, &check, None).unwrap();
    assert_eq!(result["status"]["checkState"], "connected");
    assert_eq!(result["status"]["toolsCount"], 3);
    let request = json!({"action":"reconnectSessionMcp","serverId":"manual:demo"});
    assert_eq!(check_mcp(profile, &request, None), Err("not_found"));
    let client = Client::new(&pool, profile, profile, "one");
    let first = client.call();
    let link = client.routes.link("manual:demo").unwrap();
    let result = check_mcp(profile, &request, Some(link.clone())).unwrap();
    assert_eq!(result["sessionState"]["tools"], 2);
    assert_eq!(result["status"]["checkState"], "connected");
    let next = client.call();
    assert_eq!(next["count"], 1);
    assert_ne!(first["pid"], next["pid"]);
    client.routes.cancel();
    assert_eq!(
        link.reconnect(profile, "manual:demo"),
        Err(OPERATION_RESTRICTED)
    );
}

#[test]
fn session_reuses_only_its_process_and_all_runs_in_home() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path();
    let other = profile.join("other");
    fs::create_dir(&other).unwrap();
    let pool = Pool::default();
    settings(profile, "session", &[], true);
    let a = Client::new(&pool, profile, profile, "one").call();
    let b = Client::new(&pool, profile, profile, "two").call();
    let again = Client::new(&pool, profile, profile, "one").call();
    assert_ne!(a["pid"], b["pid"]);
    assert_eq!(a["pid"], again["pid"]);
    settings(profile, "all", &[], true);
    let first = Client::new(&pool, profile, profile, "one").call();
    let second = Client::new(&pool, profile, &other, "two").call();
    assert_eq!(first["pid"], second["pid"]);
    assert_eq!(
        fs::canonicalize(first["cwd"].as_str().unwrap()).unwrap(),
        fs::canonicalize(std::env::home_dir().unwrap()).unwrap()
    );
}
