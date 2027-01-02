use super::*;
use std::fs;

const ID: &str = "manual:11111111-1111-4111-8111-111111111111";
const URL: &str = "https://docs.example.com/mcp";

fn settings() -> Value {
    json!({"version":1,"marketplace":{"mcp":[{
        "id":ID,"source":"manual","name":"docs","title":"Docs","agents":"all","on":true,
        "spec":{"type":"http","transport":"streamable-http","url":URL,"headers":[],"oauth":{"flow":"browser"}}
    }]}})
}

fn saved() -> Value {
    json!({"v":1,"kind":"browser","savedAt":now(),"url":URL,"account":null,"tokens":{"access":"test-access","refresh":"test-refresh","type":"Bearer"}})
}

fn pending(manager: &mut Manager) -> Progress {
    let active = Arc::new(AtomicBool::new(true));
    let t = Target {
        id: ID.to_owned(),
        url: URL.to_owned(),
        flow: Some("browser".into()),
        sse: false,
    };
    manager.flows.insert(
        ID.to_owned(),
        Flow {
            active: active.clone(),
            state: json!({"phase":"starting"}),
            browser: None,
        },
    );
    Progress {
        target: t,
        active,
        stage: Stage::Done(Ok(saved())),
    }
}

#[test]
fn pasted_sse_and_oauth_survive_manual_install_and_turn_planning() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path();
    let project = profile.join("project");
    fs::create_dir(&project).unwrap();
    let raw = json!({"version":1});
    let text=json!({"mcpServers":{
        "Docs.Stream":{"type":"sse","url":URL,"headers":{"X-Client":"oinas"}},
        "secure":{"transport":"sse","url":"https://oauth.example.com/stream","oauth":{"flow":"browser"}}
    }}).to_string();
    let preview =
        super::super::service(profile, &raw, &json!({"action":"previewMcp","text":text})).unwrap();
    for row in preview["rows"].as_array().unwrap() {
        assert_eq!(row["transport"], "sse");
        super::super::service(
            profile,
            &raw,
            &json!({"action":"addMcp","handle":row["handle"],"confirmed":true}),
        )
        .unwrap();
    }
    let settings = load_effective_settings(profile, &raw).unwrap();
    let installed = target(&settings, "manual:secure").unwrap();
    assert_eq!(installed.flow.as_deref(), Some("browser"));
    assert!(installed.sse);
    let plan = crate::desktop::runtime::mcp::servers(profile, &raw, "codex", &project).unwrap();
    assert_eq!(plan.len(), 1);
    assert_eq!(plan[0]["name"], "docs-stream");
    assert_eq!(plan[0]["type"], "sse");
    assert_eq!(plan[0]["headers"][0]["value"], "oinas");
}

#[test]
fn callbacks_are_bound_to_the_original_login_and_endpoint() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let mut manager = Manager::default();
    assert!(!manager.busy());
    let stale = pending(&mut manager);
    assert!(manager.busy());
    let current = pending(&mut manager);
    assert!(manager.progress(path, &settings(), stale).is_empty());
    let mut changed = settings();
    changed["marketplace"]["mcp"][0]["spec"]["url"] = json!("https://other.example.org/mcp");
    let events = manager.progress(path, &changed, current);
    assert_eq!(events[0]["oauth"]["phase"], "failed");
    let callback = pending(&mut manager);
    let ack = manager
        .request(
            path,
            &settings(),
            &json!({"action":"cancelMcpOAuth","serverId":ID}),
            |_| unreachable!(),
        )
        .unwrap();
    assert_eq!(ack["cancelled"], true);
    assert!(!manager.busy());
    assert!(manager.progress(path, &settings(), callback).is_empty());
    assert!(!path.join("market-keys.json").exists());
}

#[test]
fn credentials_are_bound_to_server_and_never_appear_in_turn_plans() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let project = path.join("project");
    fs::create_dir(&project).unwrap();
    let token = saved().to_string();
    let keys = json!({"version":3,"encrypted":false,"contents":{"values":{},"agentEnv":{},"oauth":{(ID):token}}});
    fs::write(path.join("market-keys.json"), keys.to_string()).unwrap();
    assert_eq!(
        access(path, ID, URL, None).unwrap().as_deref(),
        Some("test-access")
    );
    assert_eq!(
        require_grant(path, ID, "https://other.example.org/mcp"),
        Err(MISSING)
    );
    let plan = crate::desktop::runtime::mcp::servers(path, &settings(), "codex", &project).unwrap();
    assert_eq!(plan[0]["oauth"], true);
    assert!(plan[0]["_route"].is_object());
    assert!(!json!(plan).to_string().contains("test-access"));
    let original = storage::read_grant(path, ID).unwrap().unwrap();
    storage::clear_market_oauth_for_server(path, ID).unwrap();
    assert_eq!(
        storage::save_grant(path, ID, &saved(), Some(&original)),
        Err("conflict")
    );
    assert_eq!(access(path, ID, URL, None), Err(MISSING));
}

#[test]
fn sign_in_commit_requires_encryption_and_redacts_events() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let mut manager = Manager::default();
    let callback = pending(&mut manager);
    let events = manager.progress(path, &settings(), callback);
    assert_eq!(events[0]["event"], "mcpOAuth");
    assert_eq!(events[1]["event"], "servers.oauth");
    assert!(!json!(events).to_string().contains("test-access"));
    if cfg!(windows) {
        assert_eq!(events[1]["connectionState"], "connected");
        let disk = fs::read_to_string(path.join("market-keys.json")).unwrap();
        assert!(!disk.contains("test-access"));
        assert_eq!(
            access(path, ID, URL, None).unwrap().as_deref(),
            Some("test-access")
        );
    } else {
        assert_eq!(events[1]["connectionState"], "disconnected");
        assert!(!path.join("market-keys.json").exists());
    }
}
