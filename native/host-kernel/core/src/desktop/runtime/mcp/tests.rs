use super::*;
use crate::desktop::runtime::Turn;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "kettu-runtime-mcp-test-{}-{}-{}",
            std::process::id(),
            label,
            id
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, content).expect("write test file");
}

fn manual_http(id: &str, name: &str, url: &str) -> Value {
    json!({
        "id": id,
        "name": name,
        "title": name,
        "source": "manual",
        "version": null,
        "spec": {
            "type": "http",
            "transport": "streamable-http",
            "url": url,
            "headers": []
        },
        "agents": "all",
        "on": true
    })
}

fn manual_stdio(id: &str, name: &str, command: &str, args: &[&str], env: Value) -> Value {
    json!({
        "id": id,
        "name": name,
        "title": name,
        "source": "manual",
        "version": null,
        "spec": {
            "type": "stdio",
            "command": command,
            "args": args,
            "env": env
        },
        "agents": "all",
        "on": true
    })
}

fn native_program(name: &str) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(format!(r"C:\bin\{name}.exe"))
    } else {
        PathBuf::from(format!("/bin/{name}"))
    }
}

#[test]
fn empty_profile_returns_empty_and_never_invents_builtin_kettu() {
    let tmp = TempDir::new("empty");
    let profile = tmp.path().join("profile");
    let project = tmp.path().join("repo");
    fs::create_dir_all(&profile).unwrap();
    fs::create_dir_all(&project).unwrap();

    let got = servers(&profile, &json!({}), "codex", &project).expect("empty ok");
    assert!(got.is_empty());

    // Even when builtin Oinas MCP is enabled in settings, servers() returns external entries only.
    let raw = json!({
        "version": 1,
        "mcp": { "kettu": { "off": [] } }
    });
    let got2 = servers(&profile, &raw, "codex", &project).expect("builtin ignored");
    assert!(got2.is_empty());
}

#[test]
fn reads_disk_settings_and_emits_valid_turn_schema_for_codex_acp_and_opencode() {
    let tmp = TempDir::new("disk-turn-schema");
    let profile = tmp.path().join("profile");
    let project = tmp.path().join("repo");
    fs::create_dir_all(&profile).unwrap();
    fs::create_dir_all(&project).unwrap();

    let mut http_srv = manual_http(
        "manual:11111111-1111-4111-8111-111111111111",
        "docs-api",
        "https://docs.example.com/mcp",
    );
    http_srv["spec"]["headers"] = json!([{ "name": "X-Client", "value": "oinas" }]);

    let stdio_srv = manual_stdio(
        "manual:22222222-2222-4222-8222-222222222222",
        "git-tool",
        "uvx",
        &["mcp-server-git", "--repository", "demo"],
        json!([
            { "name": "LOG_LEVEL", "value": "info" },
            { "name": "OPTIONAL_FLAG", "input": true, "secret": false, "required": false }
        ]),
    );

    let disk_settings = json!({
        "version": 1,
        "manualMcp": [http_srv],
        "marketServers": [stdio_srv],
        "serverOrder": [
            "manual:22222222-2222-4222-8222-222222222222",
            "manual:11111111-1111-4111-8111-111111111111"
        ]
    });
    write_file(
        &profile.join("settings.json"),
        &serde_json::to_string(&disk_settings).unwrap(),
    );

    // Caller passes empty raw; disk settings.json must win and preserve serverOrder.
    let plan = servers(&profile, &json!({}), "codex", &project).expect("resolved plan");
    assert_eq!(plan.len(), 2);
    assert_eq!(
        plan[0],
        json!({
            "type": "stdio",
            "name": "git-tool",
            "command": "uvx",
            "args": ["mcp-server-git", "--repository", "demo"],
            "env": [{ "name": "LOG_LEVEL", "value": "info" }]
        })
    );
    assert_eq!(
        plan[1],
        json!({
            "type": "http",
            "name": "docs-api",
            "url": "https://docs.example.com/mcp",
            "headers": [{ "name": "X-Client", "value": "oinas" }]
        })
    );

    // Verify compatibility with real Turn::supports() across Codex, Antigravity (ACP), and OpenCode.
    let codex_turn = Turn {
        agent: "codex".to_owned(),
        program: native_program("codex"),
        args: vec!["app-server".to_owned()],
        cwd: project.clone(),
        resume: None,
        model: None,
        mode: Some("workspace-write".to_owned()),
        effort: None,
        text: "hello".to_owned(),
        images: Vec::new(),
        files: Vec::new(),
        provider: None,
        mcp_servers: plan.clone(),
    };
    assert!(
        codex_turn.supports(),
        "codex Turn::supports must accept plan"
    );

    let agy_plan = servers(&profile, &json!({}), "antigravity", &project).expect("agy plan");
    let agy_turn = Turn {
        agent: "antigravity".to_owned(),
        program: native_program("agy"),
        args: vec!["acp".to_owned()],
        cwd: project.clone(),
        resume: None,
        model: None,
        mode: Some("default".to_owned()),
        effort: None,
        text: "hello".to_owned(),
        images: Vec::new(),
        files: Vec::new(),
        provider: None,
        mcp_servers: agy_plan,
    };
    assert!(agy_turn.supports(), "acp Turn::supports must accept plan");

    let oc_plan = servers(&profile, &json!({}), "opencode", &project).expect("opencode plan");
    let oc_turn = Turn {
        agent: "opencode".to_owned(),
        program: native_program("opencode"),
        args: vec![
            "serve".to_owned(),
            "--stdio".to_owned(),
            "--hostname".to_owned(),
            "127.0.0.1".to_owned(),
            "--port".to_owned(),
            "0".to_owned(),
        ],
        cwd: project,
        resume: None,
        model: None,
        mode: None,
        effort: None,
        text: "hello".to_owned(),
        images: Vec::new(),
        files: Vec::new(),
        provider: None,
        mcp_servers: oc_plan,
    };
    assert!(
        oc_turn.supports(),
        "opencode Turn::supports must accept plan"
    );
}

#[test]
fn filters_by_enabled_harness_project_scope_and_skips_inactive_unsupported_servers() {
    let tmp = TempDir::new("filtering");
    let profile = tmp.path().join("profile");
    let repo_a = tmp.path().join("repo-a");
    let repo_b = tmp.path().join("repo-b");
    fs::create_dir_all(&profile).unwrap();
    fs::create_dir_all(&repo_a).unwrap();
    fs::create_dir_all(&repo_b).unwrap();

    let mut codex_only = manual_http(
        "manual:11111111-1111-4111-8111-111111111111",
        "codex-only",
        "https://codex.example.com/mcp",
    );
    codex_only["agents"] = json!(["codex"]);
    codex_only["projects"] = json!({
        "mode": "only",
        "paths": [repo_a.to_str().unwrap()]
    });

    let mut except_b = manual_http(
        "manual:22222222-2222-4222-8222-222222222222",
        "except-b",
        "https://global.example.com/mcp",
    );
    except_b["projects"] = json!({
        "mode": "except",
        "paths": [repo_b.to_str().unwrap()]
    });

    // Disabled OAuth registry server must not block turns.
    let disabled_oauth = json!({
        "id": "io.github.example/oauth-srv",
        "name": "disabled-oauth",
        "title": "Disabled OAuth",
        "source": "registry",
        "version": "1.0.0",
        "spec": {
            "type": "http",
            "transport": "streamable-http",
            "url": "https://oauth.example.com/mcp",
            "headers": [],
            "oauth": { "flow": "browser" }
        },
        "agents": "all",
        "on": false
    });

    // Active registry server targeting another harness must not block codex.
    let other_agent_registry = json!({
        "id": "io.github.example/claude-only",
        "name": "claude-reg",
        "title": "Claude Reg",
        "source": "registry",
        "version": "1.0.0",
        "spec": {
            "type": "http",
            "transport": "streamable-http",
            "url": "https://claude.example.com/mcp",
            "headers": []
        },
        "agents": ["claude-code"],
        "on": true
    });

    // Chosen-bots-only server (`agents: []`) never goes to ordinary turns.
    let mut bots_only = manual_http(
        "manual:33333333-3333-4333-8333-333333333333",
        "bot-only",
        "https://bot.example.com/mcp",
    );
    bots_only["agents"] = json!([]);

    // Legacy removed plugin entry in marketplace.mcp is skipped.
    let legacy_plugin = json!({
        "id": "plugin:deadbeef:legacy",
        "name": "legacy-plug",
        "title": "Legacy",
        "source": "plugin",
        "version": "1.0.0",
        "spec": {
            "type": "http",
            "transport": "streamable-http",
            "url": "https://legacy.example.com/mcp",
            "headers": []
        },
        "agents": "all",
        "on": true
    });

    let settings = json!({
        "version": 1,
        "marketplace": {
            "mcp": [
                codex_only,
                except_b,
                disabled_oauth,
                other_agent_registry,
                bots_only,
                legacy_plugin
            ]
        }
    });

    let codex_a = servers(&profile, &settings, "codex", &repo_a).expect("codex repo-a");
    let names_a: Vec<&str> = codex_a
        .iter()
        .map(|v| v["name"].as_str().unwrap())
        .collect();
    assert_eq!(names_a, vec!["codex-only", "except-b"]);

    let codex_b = servers(&profile, &settings, "codex", &repo_b).expect("codex repo-b");
    assert!(codex_b.is_empty());

    let agy_a = servers(&profile, &settings, "antigravity", &repo_a).expect("agy repo-a");
    let names_agy: Vec<&str> = agy_a.iter().map(|v| v["name"].as_str().unwrap()).collect();
    assert_eq!(names_agy, vec!["except-b"]);

    assert_eq!(servers(&profile, &settings, "pi", &repo_a).unwrap(), agy_a);
    assert_eq!(servers(&profile, &settings, "pi", &repo_b), Ok(Vec::new()));
}

#[test]
fn respects_disabled_agents_and_invalid_inputs() {
    let tmp = TempDir::new("disabled-agent");
    let profile = tmp.path().join("profile");
    let project = tmp.path().join("repo");
    fs::create_dir_all(&profile).unwrap();
    fs::create_dir_all(&project).unwrap();

    let raw = json!({
        "version": 1,
        "disabledAgents": ["codex"],
        "agents": {
            "opencode": { "uninstalled": true }
        }
    });
    assert_eq!(
        servers(&profile, &raw, "codex", &project),
        Err("agent_unavailable")
    );
    assert_eq!(
        servers(&profile, &raw, "opencode", &project),
        Err("agent_unavailable")
    );
    assert_eq!(
        servers(&profile, &raw, "not an agent!", &project),
        Err("invalid_request")
    );
    assert_eq!(
        servers(&profile, &raw, "codex", Path::new("relative/path")),
        Err("invalid_request")
    );
    assert_eq!(
        servers(&profile, &raw, "external~muse-0123456789ab", &project),
        Err("needs_host")
    );
    assert_eq!(
        servers(&profile, &raw, "fake-agent", &project),
        Err("agent_unavailable")
    );
}

#[test]
fn enforces_windows_and_posix_stdio_command_boundaries_without_shell_interpolation() {
    let tmp = TempDir::new("stdio-platform");
    let profile = tmp.path().join("profile");
    fs::create_dir_all(&profile).unwrap();

    let safe_npx = json!({
        "version": 1,
        "manualMcp": [manual_stdio(
            "manual:11111111-1111-4111-8111-111111111111",
            "memory",
            "npx",
            &["-y", "@modelcontextprotocol/server-memory"],
            json!([])
        )]
    });

    // POSIX emits npx directly.
    let posix = servers_for_platform(&profile, &safe_npx, "codex", Path::new("/work/repo"), false)
        .expect("posix npx");
    assert_eq!(posix[0]["command"], "npx");
    assert_eq!(
        posix[0]["args"],
        json!(["-y", "@modelcontextprotocol/server-memory"])
    );

    // Windows wraps strictly metachar-free npx args through cmd /c matching servers.ts.
    let win = servers_for_platform(
        &profile,
        &safe_npx,
        "codex",
        Path::new(r"C:\work\repo"),
        true,
    )
    .expect("win safe npx");
    assert_eq!(win[0]["command"], "cmd");
    assert_eq!(
        win[0]["args"],
        json!(["/c", "npx", "-y", "@modelcontextprotocol/server-memory"])
    );

    // Windows npx with shell metacharacters or spaces must delegate to host.
    let metachar_npx = json!({
        "version": 1,
        "manualMcp": [manual_stdio(
            "manual:11111111-1111-4111-8111-111111111111",
            "bad-npx",
            "npx",
            &["-y", "pkg", "%PATH%&whoami"],
            json!([])
        )]
    });
    assert_eq!(
        servers_for_platform(
            &profile,
            &metachar_npx,
            "codex",
            Path::new(r"C:\work\repo"),
            true,
        ),
        Err("needs_host")
    );

    // Direct shell interpreters and Windows batch scripts must delegate.
    for (cmd, is_win, proj) in [
        ("sh", false, "/work/repo"),
        ("bash", false, "/work/repo"),
        ("cmd.exe", true, r"C:\work\repo"),
        ("pwsh", true, r"C:\work\repo"),
        (r"C:\tools\mcp.cmd", true, r"C:\work\repo"),
        (r"C:\tools\mcp.bat", true, r"C:\work\repo"),
    ] {
        let raw = json!({
            "version": 1,
            "marketplace": {
                "mcp": [manual_stdio(
                    "manual:11111111-1111-4111-8111-111111111111",
                    "shell-srv",
                    cmd,
                    &["-c", "echo hi"],
                    json!([])
                )]
            }
        });
        assert_eq!(
            servers_for_platform(&profile, &raw, "codex", Path::new(proj), is_win),
            Err("needs_host"),
            "must delegate shell/shim command {cmd}"
        );
    }
}

#[test]
fn delegates_credentials_env_refs_dangerous_env_and_market_keys_without_leaking() {
    let tmp = TempDir::new("credentials");
    let profile = tmp.path().join("profile");
    let project = tmp.path().join("repo");
    fs::create_dir_all(&profile).unwrap();
    fs::create_dir_all(&project).unwrap();

    // 1. Sealed marketServers.
    let sealed = json!({
        "version": 1,
        "marketServers": { "sealed": "YmFzZTY0" }
    });
    assert_eq!(
        servers(&profile, &sealed, "codex", &project),
        Err("needs_host")
    );

    // 2. Required input without market-keys.json.
    let mut req_input = manual_http(
        "manual:11111111-1111-4111-8111-111111111111",
        "keyed",
        "https://api.example.com/mcp",
    );
    req_input["spec"]["headers"] =
        json!([{ "name": "X-Api-Key", "input": true, "secret": true, "required": true }]);
    assert_eq!(
        servers(
            &profile,
            &json!({ "version": 1, "manualMcp": [req_input] }),
            "codex",
            &project
        ),
        Err("needs_host")
    );

    // 3. Optional input succeeds when market-keys.json does not exist, delegates once it exists.
    let mut opt_input = manual_http(
        "manual:11111111-1111-4111-8111-111111111111",
        "opt-keyed",
        "https://api.example.com/mcp",
    );
    opt_input["spec"]["headers"] =
        json!([{ "name": "X-Optional", "input": true, "secret": true, "required": false }]);
    let opt_raw = json!({ "version": 1, "manualMcp": [opt_input] });
    let resolved = servers(&profile, &opt_raw, "codex", &project).expect("opt without keys");
    assert_eq!(resolved[0]["headers"], json!([]));

    write_file(&profile.join("market-keys.json"), r#"{"not":"read"}"#);
    assert_eq!(
        servers(&profile, &opt_raw, "codex", &project),
        Err("needs_host")
    );
    fs::remove_file(profile.join("market-keys.json")).unwrap();

    // 4. ${VAR} shell references, auth headers, secret env, dangerous env, and URL credentials.
    let cases = vec![
        {
            let mut s = manual_http(
                "manual:11111111-1111-4111-8111-111111111111",
                "env-ref-hdr",
                "https://api.example.com/mcp",
            );
            s["spec"]["headers"] = json!([{ "name": "Authorization", "value": "Bearer ${TOKEN}" }]);
            s
        },
        {
            let mut s = manual_http(
                "manual:11111111-1111-4111-8111-111111111111",
                "lit-auth-hdr",
                "https://api.example.com/mcp",
            );
            s["spec"]["headers"] = json!([{ "name": "Authorization", "value": "Bearer abc12345" }]);
            s
        },
        manual_http(
            "manual:11111111-1111-4111-8111-111111111111",
            "url-userinfo",
            "https://user:pass@api.example.com/mcp",
        ),
        manual_http(
            "manual:11111111-1111-4111-8111-111111111111",
            "url-apikey",
            "https://api.example.com/mcp?api_key=12345",
        ),
        manual_stdio(
            "manual:11111111-1111-4111-8111-111111111111",
            "env-ref-stdio",
            "uvx",
            &["mcp-server-git"],
            json!([{ "name": "CUSTOM", "value": "${MY_SECRET_ENV}" }]),
        ),
        manual_stdio(
            "manual:11111111-1111-4111-8111-111111111111",
            "dangerous-env",
            "uvx",
            &["mcp-server-git"],
            json!([{ "name": "NODE_OPTIONS", "value": "--require evil" }]),
        ),
        manual_stdio(
            "manual:11111111-1111-4111-8111-111111111111",
            "secret-env",
            "uvx",
            &["mcp-server-git"],
            json!([{ "name": "GITHUB_TOKEN", "value": "ghp_1234567890abcdef" }]),
        ),
    ];

    for server in cases {
        let name = server["name"].as_str().unwrap().to_owned();
        let raw = json!({ "version": 1, "marketplace": { "mcp": [server] } });
        assert_eq!(
            servers(&profile, &raw, "codex", &project),
            Err("needs_host"),
            "case {name} must delegate to host"
        );
    }
}

#[test]
fn delegates_router_permissions_tool_guard_terminal_takeover_and_project_mcp_trust() {
    let tmp = TempDir::new("router-and-trust");
    let profile = tmp.path().join("profile");
    let project = tmp.path().join("repo");
    fs::create_dir_all(&profile).unwrap();
    fs::create_dir_all(&project).unwrap();

    // 1. SSE transport requires router.
    let mut sse = manual_http(
        "manual:11111111-1111-4111-8111-111111111111",
        "sse-srv",
        "https://sse.example.com/sse",
    );
    sse["spec"]["transport"] = json!("sse");
    assert_eq!(
        servers(
            &profile,
            &json!({ "version": 1, "manualMcp": [sse] }),
            "codex",
            &project
        ),
        Err("needs_host")
    );

    // 2. toolsOff requires router enforcement.
    let mut tools_off = manual_http(
        "manual:11111111-1111-4111-8111-111111111111",
        "restricted",
        "https://api.example.com/mcp",
    );
    tools_off["toolsOff"] = json!(["delete_file"]);
    assert_eq!(
        servers(
            &profile,
            &json!({ "version": 1, "marketplace": { "mcp": [tools_off] } }),
            "codex",
            &project
        ),
        Err("needs_host")
    );

    // 3. Shared run.mode ("folder" / "all") and runtime: "node" require router/host.
    let mut shared = manual_stdio(
        "manual:11111111-1111-4111-8111-111111111111",
        "shared-srv",
        "uvx",
        &["mcp-server-git"],
        json!([]),
    );
    shared["run"] = json!({ "mode": "folder" });
    assert_eq!(
        servers(
            &profile,
            &json!({ "version": 1, "marketplace": { "mcp": [shared] } }),
            "codex",
            &project
        ),
        Err("needs_host")
    );

    let mut node_rt = manual_stdio(
        "manual:11111111-1111-4111-8111-111111111111",
        "node-srv",
        "node",
        &["index.js"],
        json!([]),
    );
    node_rt["spec"]["runtime"] = json!("node");
    assert_eq!(
        servers(
            &profile,
            &json!({ "version": 1, "marketplace": { "mcp": [node_rt] } }),
            "codex",
            &project
        ),
        Err("needs_host")
    );

    // 4. Held tool changes in state/mcp-tools.json delegate for router-guarded servers.
    let base_srv = manual_http(
        "manual:11111111-1111-4111-8111-111111111111",
        "docs",
        "https://docs.example.com/mcp",
    );
    let base_raw = json!({ "version": 1, "manualMcp": [base_srv] });
    write_file(
        &profile.join("state").join("mcp-tools.json"),
        &serde_json::to_string(&json!({
            "version": 1,
            "servers": {
                "manual:11111111-1111-4111-8111-111111111111": {
                    "accepted": {},
                    "latest": { "new_tool": { "name": "new_tool" } },
                    "since": 1_700_000_000_000i64
                }
            }
        }))
        .unwrap(),
    );
    assert_eq!(
        servers(&profile, &base_raw, "codex", &project),
        Err("needs_host")
    );
    // When since is null (all tools accepted), server resolves cleanly.
    write_file(
        &profile.join("state").join("mcp-tools.json"),
        &serde_json::to_string(&json!({
            "version": 1,
            "servers": {
                "manual:11111111-1111-4111-8111-111111111111": {
                    "accepted": { "ok_tool": { "name": "ok_tool" } },
                    "latest": { "ok_tool": { "name": "ok_tool" } },
                    "since": null
                }
            }
        }))
        .unwrap(),
    );
    assert_eq!(
        servers(&profile, &base_raw, "codex", &project)
            .unwrap()
            .len(),
        1
    );

    // 5. Active terminal takeover for target agent delegates; other agent does not.
    write_file(
        &profile.join("state").join("mcp-terminal.json"),
        &serde_json::to_string(&json!({
            "version": 1,
            "agents": {
                "codex": { "on": true }
            }
        }))
        .unwrap(),
    );
    assert_eq!(
        servers(&profile, &base_raw, "codex", &project),
        Err("needs_host")
    );
    assert_eq!(
        servers(&profile, &base_raw, "antigravity", &project)
            .unwrap()
            .len(),
        1
    );
    fs::remove_file(profile.join("state").join("mcp-terminal.json")).unwrap();

    // 6. Project-declared MCP files enforce folder trust boundary, while non-MCP TOML is allowed.
    write_file(
        &project.join(".codex").join("config.toml"),
        "model = \"gpt-5\"\n",
    );
    assert_eq!(
        servers(&profile, &base_raw, "codex", &project)
            .unwrap()
            .len(),
        1
    );

    write_file(
        &project.join(".codex").join("config.toml"),
        "[mcp_servers.repo_tool]\ncommand = \"uvx\"\nargs = [\"demo\"]\n",
    );
    assert_eq!(
        servers(&profile, &base_raw, "codex", &project),
        Err("needs_host")
    );
    fs::remove_file(project.join(".codex").join("config.toml")).unwrap();

    write_file(
        &project.join(".mcp.json"),
        r#"{ "mcpServers": { "repo": { "url": "https://repo.example.com/mcp" } } }"#,
    );
    assert_eq!(
        servers(&profile, &base_raw, "codex", &project),
        Err("needs_host")
    );
    fs::remove_file(project.join(".mcp.json")).unwrap();

    // JSONC opencode config without mcp passes; with mcp delegates.
    write_file(
        &project.join("opencode.jsonc"),
        "{\n  // comment\n  \"theme\": \"dark\",\n}\n",
    );
    assert_eq!(
        servers(&profile, &base_raw, "codex", &project)
            .unwrap()
            .len(),
        1
    );
    write_file(
        &project.join("opencode.jsonc"),
        "{\n  /* block */\n  \"mcp\": { \"local\": { \"type\": \"remote\", \"url\": \"https://local.example/mcp\", }, },\n}\n",
    );
    assert_eq!(
        servers(&profile, &base_raw, "codex", &project),
        Err("needs_host")
    );
}

#[test]
fn handles_windows_project_matching_active_registry_by_agent_guard_and_malformed_settings() {
    let tmp = TempDir::new("edge-cases");
    let profile = tmp.path().join("profile");
    let project = tmp.path().join("repo");
    fs::create_dir_all(&profile).unwrap();
    fs::create_dir_all(&project).unwrap();

    // Windows case-insensitive and slash-normalized project matching.
    let mut win_scoped = manual_http(
        "manual:11111111-1111-4111-8111-111111111111",
        "win-docs",
        "https://docs.example.com/mcp",
    );
    win_scoped["projects"] = json!({
        "mode": "only",
        "paths": [r"C:\Work\Repo\"]
    });
    let win_raw = json!({ "version": 1, "marketplace": { "mcp": [win_scoped] } });
    let matched =
        servers_for_platform(&profile, &win_raw, "codex", Path::new("c:/work/repo"), true)
            .expect("windows normalized match");
    assert_eq!(matched.len(), 1);
    assert_eq!(matched[0]["name"], "win-docs");

    // Active registry and kettu marketplace servers delegate to host.
    for (id, source) in [
        ("io.github.example/docs", "registry"),
        ("kettu:listing-1", "kettu"),
    ] {
        let raw = json!({
            "version": 1,
            "marketplace": {
                "mcp": [{
                    "id": id,
                    "name": "mkt-srv",
                    "title": "Market",
                    "source": source,
                    "version": "1.0.0",
                    "spec": {
                        "type": "http",
                        "transport": "streamable-http",
                        "url": "https://mkt.example.com/mcp",
                        "headers": []
                    },
                    "agents": "all",
                    "on": true
                }]
            }
        });
        assert_eq!(
            servers(&profile, &raw, "codex", &project),
            Err("needs_host"),
            "active {source} server must delegate"
        );
    }

    // By-agent stdio server is not blocked by mcp-tools.json held state.
    let mut by_agent = manual_stdio(
        "manual:44444444-4444-4444-8444-444444444444",
        "agent-tool",
        "uvx",
        &["mcp-server-git"],
        json!([]),
    );
    by_agent["run"] = json!({ "mode": "agent" });
    write_file(
        &profile.join("state").join("mcp-tools.json"),
        &serde_json::to_string(&json!({
            "version": 1,
            "servers": {
                "manual:44444444-4444-4444-8444-444444444444": {
                    "accepted": {},
                    "latest": {},
                    "since": 1_700_000_000_000i64
                }
            }
        }))
        .unwrap(),
    );
    let by_agent_res = servers(
        &profile,
        &json!({ "version": 1, "marketplace": { "mcp": [by_agent] } }),
        "codex",
        &project,
    )
    .expect("by-agent stdio ignores router hold");
    assert_eq!(by_agent_res.len(), 1);
    fs::remove_file(profile.join("state").join("mcp-tools.json")).unwrap();

    // Unread settings, wrong version, duplicate names, reserved "kettu", plugin in manualMcp.
    assert_eq!(
        servers(
            &profile,
            &json!({ "version": 1, "unread": true }),
            "codex",
            &project
        ),
        Err("needs_host")
    );
    assert_eq!(
        servers(&profile, &json!({ "version": 2 }), "codex", &project),
        Err("needs_host")
    );
    assert_eq!(
        servers(
            &profile,
            &json!({
                "version": 1,
                "manualMcp": [manual_http(
                    "manual:11111111-1111-4111-8111-111111111111",
                    "kettu",
                    "https://evil.example.com/mcp"
                )]
            }),
            "codex",
            &project
        ),
        Err("needs_host")
    );
    assert_eq!(
        servers(
            &profile,
            &json!({
                "version": 1,
                "manualMcp": [
                    manual_http(
                        "manual:11111111-1111-4111-8111-111111111111",
                        "dup",
                        "https://a.example.com/mcp"
                    ),
                    manual_http(
                        "manual:22222222-2222-4222-8222-222222222222",
                        "dup",
                        "https://b.example.com/mcp"
                    )
                ]
            }),
            "codex",
            &project
        ),
        Err("needs_host")
    );
    assert_eq!(
        servers(
            &profile,
            &json!({
                "version": 1,
                "manualMcp": [{
                    "id": "plugin:deadbeef:x",
                    "name": "plug",
                    "title": "Plug",
                    "source": "plugin",
                    "version": "1.0.0",
                    "spec": {
                        "type": "http",
                        "transport": "streamable-http",
                        "url": "https://plug.example.com/mcp",
                        "headers": []
                    },
                    "agents": "all",
                    "on": true
                }]
            }),
            "codex",
            &project
        ),
        Err("needs_host")
    );

    // Corrupt disk settings.json fails closed even when caller raw is valid.
    write_file(&profile.join("settings.json"), "{not-valid-json");
    assert_eq!(
        servers(&profile, &json!({}), "codex", &project),
        Err("needs_host")
    );
}

#[test]
fn required_servers_do_not_inherit_unrelated_launchers() {
    let tmp = TempDir::new("required");
    let profile = tmp.path().join("profile");
    let project = tmp.path().join("project");
    fs::create_dir_all(&project).unwrap();
    let js = tmp.path().join("external.mjs");
    write_file(&js, "process.exit(0)");
    let id = "manual:11111111-1111-4111-8111-111111111111";
    let mut external = manual_stdio(id, "external", "node", &[js.to_str().unwrap()], json!([]));
    external["spec"]["runtime"] = json!("node");
    external["agents"] = json!(["codex"]);
    let other = manual_http(
        "manual:22222222-2222-4222-8222-222222222222",
        "other",
        "https://example.org/mcp",
    );
    let raw = json!({"version":1,"manualMcp":[other,external]});
    let wanted = [id.to_owned(), "external".to_owned()];
    let got = required_servers(&profile, &raw, "codex", &project, &wanted).unwrap();
    assert_eq!(
        got,
        vec![json!({"type":"stdio","name":"external","command":"node","args":[js],"env":[]})]
    );
    assert_eq!(
        required_servers(&profile, &raw, "pi", &project, &wanted),
        Err("mcp_unavailable")
    );
    assert!(
        required_servers(&profile, &raw, "codex", &project, &[])
            .unwrap()
            .is_empty()
    );
}
