use super::*;
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    sync::atomic::AtomicBool,
};

fn settings() -> Value {
    json!({"version":1,"agentRegistrationVersion":1,"agents":{"codex":{"enabled":true}}})
}

fn create(state: &mut State, profile: &Path, address: &str) -> String {
    let result=state.service(profile,&settings(),&json!({"action":"createProvider","name":"Local",
        "endpoints":{"responses":address},"authKind":"none","models":[{"id":"vendor/model","contextWindow":64000}]})).unwrap();
    assert_eq!(result["providers"][0]["totalModelCount"], 1);
    assert!(!result.to_string().contains(address));
    result["providers"][0]["id"].as_str().unwrap().to_owned()
}

#[test]
fn selected_provider_is_checked_again_on_launch_and_removal() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path();
    let s = settings();
    let mut state = State::default();
    let id = create(
        &mut state,
        path,
        "http://127.0.0.1:8000/private/v1/responses",
    );
    let result = state
        .service(
            path,
            &s,
            &json!({"action":"bind","providerId":id,"agentId":"codex"}),
        )
        .unwrap();
    let b = &result["agents"][0]["bindings"][0];
    assert_eq!(b["mainModel"], "vendor/model");
    assert_eq!(b["route"], json!({"kind":"direct","protocol":"responses"}));
    assert!(!result.to_string().contains("/private"));
    state
        .service(
            path,
            &s,
            &json!({"action":"setDefault","agentId":"codex",
        "target":{"kind":"provider","providerId":id,"model":"vendor/model"}}),
        )
        .unwrap();
    let mut choices = json!({"models":[]});
    Choices::default()
        .append(path, "codex", &mut choices)
        .unwrap();
    let encoded = format!("kettu-provider:{id}/vendor/model");
    assert_eq!(choices["model"], encoded);
    assert_eq!(choices["models"][0]["id"], encoded);
    let launch = resolve_launch(path, "codex", Some(&encoded))
        .unwrap()
        .unwrap();
    assert_eq!(encode(&launch.selection).unwrap(), encoded);
    let mut params = json!({"config":{"sandbox_mode":"read-only"}});
    assert!(launch.configure(&mut params).unwrap().is_none());
    assert_eq!(params["config"]["sandbox_mode"], "read-only");
    assert_eq!(params["config"]["model_context_window"], 64000);
    assert_eq!(
        params["config"]["model_providers"][params["modelProvider"].as_str().unwrap()]["base_url"],
        "http://127.0.0.1:8000/private/v1"
    );
    state.service(path,&s,&json!({"action":"toggleModel","providerId":id,"modelId":"vendor/model","enabled":false})).unwrap();
    assert!(matches!(
        resolve_launch(path, "codex", Some(&encoded)),
        Err(RESTRICTED)
    ));
    assert_eq!(
        state.service(
            path,
            &s,
            &json!({"action":"removeProvider","providerId":id})
        ),
        Err(INVALID)
    );
    let result = state
        .service(
            path,
            &s,
            &json!({"action":"removeProvider","providerId":id,"confirmed":true}),
        )
        .unwrap();
    assert_eq!(result["providers"], json!([]));
    assert_eq!(result["agents"][0]["bindings"], json!([]));
    assert!(result["agents"][0]["defaultSelection"].is_null());
    assert!(matches!(
        resolve_launch(path, "codex", Some(&encoded)),
        Err(MISSING)
    ));
}

#[test]
fn routes_respect_model_protocols_and_explicit_conversion_preferences() {
    let p = json!({"authKind":"bearer","endpoints":{"responses":"https://api.example/v1","chat":"https://api.example/v1"}});
    let m = json!({"protocols":["chat"]});
    assert_eq!(bindings::route("codex", &p, true, None)["kind"], "direct");
    assert_eq!(
        bindings::route("codex", &p, true, Some(&m)),
        json!({"kind":"convert","agentProtocol":"responses","upstreamProtocol":"chat"})
    );
    assert_eq!(
        bindings::route("codex", &p, false, Some(&m))["reason"],
        "conversion-disabled"
    );
    assert_eq!(
        bindings::route("pi", &p, true, Some(&json!({"protocols":["gemini"]})))["kind"],
        "unavailable"
    );
}

#[test]
fn opencode_only_uses_the_requested_scoped_model() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path();
    let s = json!({"agents":{"opencode":{"enabled":true}}});
    let mut state = State::default();
    let id = create(&mut state, path, "http://localhost:6401/v1");
    state
        .service(
            path,
            &s,
            &json!({"action":"bind","agentId":"opencode","providerId":id}),
        )
        .unwrap();
    let encoded = format!("kettu-provider:{id}/vendor/model");
    let launch = resolve_launch(path, "opencode", Some(&encoded))
        .unwrap()
        .unwrap();
    assert_eq!(
        launch.opencode_model("vendor/model").unwrap(),
        format!("kettu_{id}/vendor/model")
    );
    assert_eq!(launch.opencode_model("other"), Err(RESTRICTED));
    assert!(matches!(
        resolve_launch(path, "codex", Some(&encoded)),
        Err(RESTRICTED)
    ));
}

#[test]
fn pi_default_keeps_provider_config_out_of_argv_and_the_extension_file() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path();
    let s = json!({"agents":{"pi":{"enabled":true}}});
    let mut state = State::default();
    let address = "https://pi.example/private/v1";
    let id = create(&mut state, path, address);
    state
        .service(
            path,
            &s,
            &json!({"action":"bind","agentId":"pi","providerId":id}),
        )
        .unwrap();
    state
        .service(
            path,
            &s,
            &json!({
                "action":"setDefault","agentId":"pi",
                "target":{"kind":"provider","providerId":id,"model":"vendor/model"}
            }),
        )
        .unwrap();
    let provider = default_launch(path, "pi").unwrap().unwrap();
    assert_eq!(
        provider.encoded_model().unwrap(),
        format!("kettu-provider:{id}/vendor/model")
    );
    let mut cmd = std::process::Command::new("pi");
    let config = provider
        .configure_process("pi", Some("vendor/model"), &mut cmd)
        .unwrap();
    assert_eq!(config.args[0], "-e");
    let path = std::path::PathBuf::from(&config.args[1]);
    let source = std::fs::read_to_string(&path).unwrap();
    assert!(source.contains("delete process.env.KETTU_PI_PROVIDER"));
    assert!(!source.contains(address));
    assert!(!config.args.join(" ").contains(address));
    let vars: HashMap<_, _> = cmd.get_envs().collect();
    let raw = vars[std::ffi::OsStr::new("KETTU_PI_PROVIDER")].unwrap();
    let payload: Value = serde_json::from_str(raw.to_str().unwrap()).unwrap();
    assert_eq!(payload["api"], "openai-responses");
    assert_eq!(payload["baseUrl"], address);
    assert_eq!(payload["providerKey"], format!("kettu_{id}"));
    assert_eq!(payload["models"][0]["id"], "vendor/model");
    drop(config);
    assert!(!path.exists());
}

#[test]
fn claude_provider_keeps_auth_out_of_argv_and_clears_conflicting_credentials() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path();
    let mut state = State::default();
    let s = json!({"agents":{"claude-code":{"enabled":true}}});
    let result = state
        .service(
            path,
            &s,
            &json!({
                "action":"createProvider","name":"Claude gateway",
                "endpoints":{"anthropic":"https://gateway.example/proxy"},
                "authKind":"none","models":[{"id":"sonnet"}]
            }),
        )
        .unwrap();
    let id = result["providers"][0]["id"].as_str().unwrap();
    state
        .service(
            path,
            &s,
            &json!({"action":"bind","agentId":"claude-code","providerId":id}),
        )
        .unwrap();
    let encoded = format!("kettu-provider:{id}/sonnet");
    let provider = resolve_launch(path, "claude-code", Some(&encoded))
        .unwrap()
        .unwrap();
    let mut cmd = std::process::Command::new("claude");
    let config = provider
        .configure_process("claude-code", Some("sonnet"), &mut cmd)
        .unwrap();
    assert!(config.args.is_empty());
    let env: HashMap<_, _> = cmd
        .get_envs()
        .map(|(k, v)| (k.to_str().unwrap(), v.and_then(|v| v.to_str())))
        .collect();
    assert_eq!(
        env["ANTHROPIC_BASE_URL"],
        Some("https://gateway.example/proxy")
    );
    assert_eq!(env["ANTHROPIC_MODEL"], Some("sonnet"));
    assert_eq!(env["CLAUDE_CODE_OAUTH_TOKEN"], None);
    assert_eq!(env["ANTHROPIC_AUTH_TOKEN"], None);
    assert!(
        provider
            .configure_process("claude-code", Some("opus"), &mut cmd)
            .is_err()
    );
}

#[test]
fn process_adapters_keep_the_selected_protocol_and_remove_private_configs() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path();
    let mut state = State::default();
    let id = create(&mut state, path, "https://gateway.example/custom/v1");
    let encoded = format!("kettu-provider:{id}/vendor/model");
    for harness in ["goose", "fast-agent", "codewhale"] {
        let s = json!({"agents":{(harness):{"enabled":true}}});
        state
            .service(
                path,
                &s,
                &json!({"action":"bind","agentId":harness,"providerId":id}),
            )
            .unwrap();
        let provider = resolve_launch(path, harness, Some(&encoded))
            .unwrap()
            .unwrap();
        let mut cmd = std::process::Command::new(harness);
        let config = provider
            .configure_process(harness, Some("vendor/model"), &mut cmd)
            .unwrap();
        let env: HashMap<_, _> = cmd
            .get_envs()
            .filter_map(|(k, v)| Some((k.to_str()?, v?.to_str()?)))
            .collect();
        if harness == "goose" {
            assert_eq!(env["OPENAI_HOST"], "https://gateway.example");
            assert_eq!(env["OPENAI_BASE_PATH"], "custom/v1/responses");
            assert_eq!(env["GOOSE_MODEL"], "vendor/model");
            continue;
        }
        let private = if harness == "fast-agent" {
            assert_eq!(env["FAST_AGENT_MODEL"], "responses.vendor/model");
            assert_eq!(config.args[0], "--config-path");
            std::path::PathBuf::from(&config.args[1])
        } else {
            std::path::PathBuf::from(env["CODEWHALE_CONFIG_PATH"])
        };
        let file = std::fs::read_to_string(&private).unwrap();
        assert!(file.contains("https://gateway.example/custom/v1"));
        assert!(!file.contains("local-no-key"));
        if harness == "codewhale" {
            let doc: Value = toml::from_str(&file).unwrap();
            assert_eq!(doc["providers"]["kettu"]["wire"], "responses");
        }
        drop(config);
        assert!(!private.exists());
    }
}

#[test]
fn an_unpinned_job_refuses_to_pick_between_multiple_bound_accounts() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path();
    let mut state = State::default();
    let first = create(&mut state, path, "https://first.example/v1");
    let s = settings();
    let created = state
        .service(
            path,
            &s,
            &json!({
                "action":"createProvider","name":"Second","authKind":"none",
                "endpoints":{"responses":"https://second.example/v1"},
                "models":[{"id":"vendor/model"}]
            }),
        )
        .unwrap();
    for row in created["providers"].as_array().unwrap() {
        state
            .service(
                path,
                &s,
                &json!({"action":"bind","agentId":"codex","providerId":row["id"]}),
            )
            .unwrap();
    }
    state
        .service(
            path,
            &s,
            &json!({"action":"setOfficialDisabled","agentId":"codex","disabled":true}),
        )
        .unwrap();
    assert!(matches!(
        default_launch(path, "codex"),
        Err("provider_selection_required")
    ));
    let mut choices = json!({"models":[]});
    Choices::default()
        .append(path, "codex", &mut choices)
        .unwrap();
    assert_eq!(choices["models"].as_array().unwrap().len(), 2);
    assert!(choices["model"].is_null());
    state.service(path, &s, &json!({
        "action":"setDefault","agentId":"codex","target":{"kind":"provider","providerId":first}
    })).unwrap();
    let selected = default_launch(path, "codex").unwrap().unwrap();
    assert_eq!(selected.selection["providerId"], first);
    assert!(matches!(
        resolve_launch(path, "codex~work", Some(&selected.encoded_model().unwrap())),
        Err(RESTRICTED)
    ));
}

#[test]
fn unauthenticated_gemini_routes_do_not_forward_a_stored_key() {
    let headers = network::headers(&json!({"authKind":"none"}), Some("unused"), "gemini").unwrap();
    assert!(!headers.contains_key("x-goog-api-key"));
}

#[test]
fn credentials_are_bound_to_the_full_address_and_never_projected() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path();
    let s = settings();
    let mut state = State::default();
    let id = create(&mut state, path, "https://proxy.example/old/v1");
    let key = "private-test-material";
    storage::write_compact_json_atomic(path,&["market-keys.json"],&json!({"version":3,"encrypted":false,
        "contents":{"values":{},"oauth":{},"agentEnv":{},"providerKeys":{(id.clone()):key},"providerKeyAddresses":{(id.clone()):["https://proxy.example/old/v1"]}}})).unwrap();
    let first = state.service(path, &s, &json!({"action":"list"})).unwrap();
    assert_eq!(first["providers"][0]["keyUnconfirmed"], false);
    assert_eq!(first["providers"][0]["keyConfigured"], true);
    let next = state
        .service(
            path,
            &s,
            &json!({"action":"updateProvider","providerId":id,
        "endpoints":{"responses":"https://proxy.example/new/v1"}}),
        )
        .unwrap();
    assert_eq!(next["providers"][0]["keyUnconfirmed"], true);
    assert!(!next.to_string().contains(key));
    assert!(!next.to_string().contains("/new"));
    assert!(matches!(
        Task::prepare(path, &json!({"action":"probeProvider","providerId":id})),
        Err(RESTRICTED)
    ));
    assert_eq!(
        state.service(
            path,
            &s,
            &json!({"action":"confirmKey","providerId":id,"confirmed":true,
        "expectedHosts":{"responses":"other.example"}})
        ),
        Err(CONFLICT)
    );
    #[cfg(windows)]
    {
        let result = state
            .service(
                path,
                &s,
                &json!({"action":"confirmKey","providerId":id,"confirmed":true,
            "expectedHosts":{"responses":"proxy.example"}}),
            )
            .unwrap();
        assert_eq!(result["providers"][0]["keyUnconfirmed"], false);
        let saved = std::fs::read_to_string(path.join("market-keys.json")).unwrap();
        assert!(!saved.contains(key));
        assert_eq!(
            serde_json::from_str::<Value>(&saved).unwrap()["encrypted"],
            true
        );
        assert_eq!(Library::load(path).unwrap().key(&id), Some(key));
    }
}

#[test]
fn sync_previews_are_single_use_and_protect_bound_models() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path();
    let s = settings();
    let mut state = State::default();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let id = create(
        &mut state,
        path,
        &format!("http://{}/v1", listener.local_addr().unwrap()),
    );
    state
        .service(
            path,
            &s,
            &json!({"action":"bind","providerId":id,"agentId":"codex"}),
        )
        .unwrap();
    let request = Task::prepare(path, &json!({"action":"syncModels","providerId":id})).unwrap();
    let peer = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(3)))
            .unwrap();
        let mut incoming = BufReader::new(&socket).lines();
        assert!(
            incoming
                .next()
                .unwrap()
                .unwrap()
                .starts_with("GET /v1/models ")
        );
        for line in incoming {
            if line.unwrap().is_empty() {
                break;
            }
        }
        let body = r#"{"data":[{"id":"new-model","context_window":8192}]}"#;
        write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    });
    let result = request
        .run(&AtomicBool::new(false))
        .unwrap()
        .commit(path, &s, &mut state)
        .unwrap();
    peer.join().unwrap();
    let view = &result["syncPreview"];
    assert_eq!(view["added"][0]["id"], "new-model");
    assert_eq!(view["missing"][0]["id"], "vendor/model");
    assert!(
        !view["missing"][0]["protectedBy"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(result["providers"][0]["totalModelCount"], 1);
    let mut apply = json!({"action":"applyModelSync","providerId":id,"syncToken":view["syncToken"],"addIds":["new-model"],"removeIds":["vendor/model"]});
    assert_eq!(state.service(path, &s, &apply), Err(RESTRICTED));
    apply["removeIds"] = json!([]);
    let applied = state.service(path, &s, &apply).unwrap();
    assert_eq!(applied["providers"][0]["totalModelCount"], 2);
    assert!(applied["syncPreview"].is_null());
    assert_eq!(state.service(path, &s, &apply), Err(CONFLICT));
}

#[test]
fn catalog_and_discovery_confirm_the_original_target() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path();
    let mut state = State::default();
    let mut s = settings();
    s["agents"]["codex"]["configDir"] = json!(path);
    let config = path.join("config.toml");
    std::fs::write(&config,"[model_providers.demo]\nbase_url='https://example.test/private'\nexperimental_bearer_token='hidden-test-token'\n").unwrap();
    let result = state
        .service(path, &s, &json!({"action":"list","catalog":true}))
        .unwrap();
    assert!(result["catalog"]["presets"][0]["hosts"].is_object());
    assert!(result["catalog"]["presets"][0].get("endpoints").is_none());
    assert!(!result.to_string().contains("hidden-test-token"));
    let candidate = &result["discovered"][0];
    assert_eq!(candidate["keyFound"], true);
    std::fs::write(
        config,
        "[model_providers.demo]\nbase_url='https://changed.test/v1'\n",
    )
    .unwrap();
    assert_eq!(
        state.service(
            path,
            &s,
            &json!({"action":"importDiscovered","opaqueId":candidate["opaqueId"],"confirmed":true})
        ),
        Err(CONFLICT)
    );
    assert_eq!(
        state.service(
            path,
            &s,
            &json!({"action":"createProvider","presetId":result["catalog"]["presets"][0]["id"],
        "name":"Example","catalogSequence":0})
        ),
        Err(CONFLICT)
    );
}
