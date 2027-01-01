//! One bounded queue per upstream. Only this worker writes to the child or
//! remote session. Each response returns through the originating request's
//! private sender, even when clients use identical JSON-RPC ids.

use super::super::upstream::Remote;
use super::*;
use crate::desktop::market::instances::Instance;
use crate::desktop::runtime::{Channel, Environment, Input, Outcome, Turn, stdio};
use std::time::Instant;

pub(super) fn run(
    folder: &Path,
    first: Call,
    queued: mpsc::Receiver<Call>,
    disconnect: impl FnOnce() + Send + 'static,
) {
    let grant = first.grant.clone();
    let register = move || {
        let mode = grant.spec["_route"]["mode"]
            .as_str()
            .ok_or(INVALID_MCP_CONFIG)?;
        Instance::register(&grant.profile, &grant.id, folder, mode, disconnect)
    };
    let mut call = first;
    if let Err(reason) = serve(folder, &mut call, queued, register) {
        let _ = call.reply.send(Err(error(reason)));
    }
}

fn serve(
    folder: &Path,
    call: &mut Call,
    queued: mpsc::Receiver<Call>,
    register: impl FnOnce() -> DriverResult<Instance>,
) -> DriverResult<()> {
    call.allowed()?;
    let grant = call.grant.clone();
    connect(folder, &grant.profile, &grant.id, &grant.spec, |exchange| {
        process(call, queued, exchange, register)
    })
}

fn connect(
    folder: &Path,
    profile: &Path,
    id: &str,
    spec: &Value,
    run: impl FnOnce(&mut Exchange<'_>) -> DriverResult<()>,
) -> DriverResult<()> {
    if spec["type"] == "stdio" {
        let turn = command(folder, spec)?;
        let (_, controls) = mpsc::channel();
        stdio::drive(&turn, controls, &mut |_| Err(UNAVAILABLE), |_, channel| {
            let mut exchange = |rpc: &Value, cancel: &CancelToken, timeout: Duration| {
                exchange_stdio(channel, rpc, cancel, timeout)
            };
            run(&mut exchange)?;
            Ok(Outcome::Completed)
        })?;
        Ok(())
    } else {
        let mut remote = Remote::connect(profile, id, spec)?;
        run(&mut |rpc, cancel, timeout| remote.exchange(rpc, cancel, timeout))
    }
}

type Exchange<'a> = dyn FnMut(&Value, &CancelToken, Duration) -> DriverResult<Option<Value>> + 'a;

fn initialize(
    exchange: &mut Exchange<'_>,
    cancel: &CancelToken,
    timeout: Duration,
) -> DriverResult<Value> {
    let init = json!({
        "jsonrpc":"2.0", "id":1, "method":"initialize",
        "params":{"protocolVersion":"2025-11-25", "capabilities":{},
            "clientInfo":{"name":"Oinas","version":env!("CARGO_PKG_VERSION")}}
    });
    let mut hello = exchange(&init, cancel, timeout)?.ok_or(UNAVAILABLE)?["result"].take();
    let capabilities = hello["capabilities"].as_object_mut().ok_or(UNAVAILABLE)?;
    capabilities.retain(|name, _| {
        matches!(
            name.as_str(),
            "tools" | "prompts" | "resources" | "completions"
        )
    });
    for feature in capabilities.values_mut() {
        if let Some(map) = feature.as_object_mut() {
            map.remove("listChanged");
            map.remove("subscribe");
        }
    }
    exchange(
        &json!({"jsonrpc":"2.0", "method":"notifications/initialized"}),
        cancel,
        timeout,
    )?;
    Ok(hello)
}

pub(super) fn inspect(
    hello: &Value,
    mut list: impl FnMut(&Value) -> DriverResult<Value>,
) -> DriverResult<usize> {
    if !hello["capabilities"]["tools"].is_object() {
        return Ok(0);
    }
    let mut params = json!({});
    let mut cursors = HashSet::new();
    let mut names = HashSet::new();
    for _ in 0..64 {
        let page = list(&params)?;
        for tool in page["tools"].as_array().ok_or(UNAVAILABLE)? {
            let name = tool["name"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 256)
                .ok_or(UNAVAILABLE)?;
            if !names.insert(name.to_owned()) || names.len() > 2000 {
                return Err(UNAVAILABLE);
            }
        }
        if page["nextCursor"].is_null() {
            return Ok(names.len());
        }
        let cursor = page["nextCursor"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 4096)
            .ok_or(UNAVAILABLE)?;
        if !cursors.insert(cursor.to_owned()) {
            return Err(UNAVAILABLE);
        }
        params["cursor"] = json!(cursor);
    }
    Err(UNAVAILABLE)
}

pub(super) fn probe(
    profile: &Path,
    id: &str,
    spec: &Value,
    timeout: Duration,
) -> DriverResult<usize> {
    let home = std::env::home_dir().ok_or(UNAVAILABLE)?;
    let cancel = CancelToken::default();
    let mut count = 0;
    connect(&home, profile, id, spec, |exchange| {
        let hello = initialize(exchange, &cancel, timeout)?;
        let mut seq = 1;
        let deadline = Instant::now() + timeout;
        count = inspect(&hello, |params| {
            seq += 1;
            let msg = json!({"jsonrpc":"2.0","id":seq,"method":"tools/list","params":params});
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .ok_or("mcp_timeout")?;
            Ok(exchange(&msg, &cancel, remaining)?.ok_or(UNAVAILABLE)?["result"].take())
        })?;
        Ok(())
    })?;
    Ok(count)
}

fn process(
    call: &mut Call,
    queued: mpsc::Receiver<Call>,
    exchange: &mut Exchange<'_>,
    register: impl FnOnce() -> DriverResult<Instance>,
) -> DriverResult<()> {
    let route = &call.grant.spec["_route"];
    let timeout = Duration::from_secs(route["startSeconds"].as_u64().ok_or(INVALID_MCP_CONFIG)?);
    let idle = Duration::from_secs(route["idleMinutes"].as_u64().ok_or(INVALID_MCP_CONFIG)? * 60);
    let hello = initialize(exchange, &call.cancel, timeout)?;
    let instance = register()?;
    let mut seq = 1u64;
    loop {
        instance.begin(&call.cancel)?;
        let result = match call.allowed() {
            Err(reason) => Err(error(reason)),
            Ok(_) if call.method == "initialize" => Ok(hello.clone()),
            Ok(disabled) => {
                seq = seq.checked_add(1).ok_or(UNAVAILABLE)?;
                let mut rpc = json!({"jsonrpc":"2.0", "id":seq, "method":call.method});
                if !call.params.is_null() {
                    rpc["params"] = call.params.take();
                }
                let mut reply =
                    exchange(&rpc, &call.cancel, Duration::from_secs(600))?.ok_or(UNAVAILABLE)?;
                if reply["jsonrpc"] != "2.0" || reply["id"] != seq || !reply.is_object() {
                    return Err(UNAVAILABLE);
                }
                if let Some(code) = reply["error"]["code"].as_i64() {
                    Err((code, "MCP upstream rejected the request".to_owned()))
                } else {
                    let mut result = reply["result"].take();
                    if !result.is_object() {
                        return Err(UNAVAILABLE);
                    }
                    if call.method == "tools/list" {
                        let tools = result["tools"].as_array_mut().ok_or(UNAVAILABLE)?;
                        tools.retain(|tool| {
                            tool["name"]
                                .as_str()
                                .is_some_and(|name| !disabled.contains(name))
                        });
                    }
                    Ok(result)
                }
            }
        };
        instance.idle(
            idle.as_secs(),
            call.method == "tools/call" && result.is_ok(),
        );
        let _ = call.reply.send(result);
        match queued.recv_timeout(idle) {
            Ok(next) => *call = next,
            Err(_) => return Ok(()),
        }
    }
}

impl Call {
    fn allowed(&self) -> DriverResult<HashSet<String>> {
        if self.cancel.is_cancelled() {
            return Err(CANCELLED);
        }
        let disabled = self.grant.policy()?;
        if self.method == "tools/call"
            && self.params["name"]
                .as_str()
                .is_none_or(|name| disabled.contains(name))
        {
            return Err(OPERATION_RESTRICTED);
        }
        Ok(disabled)
    }
}

fn exchange_stdio(
    channel: &mut dyn Channel,
    rpc: &Value,
    cancel: &CancelToken,
    timeout: Duration,
) -> DriverResult<Option<Value>> {
    let deadline = Instant::now() + timeout;
    channel.send(rpc.clone())?;
    let Some(id) = rpc.get("id") else {
        return Ok(None);
    };
    loop {
        if cancel.is_cancelled() {
            channel.send(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":id}}))?;
            return Err(CANCELLED);
        }
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or("mcp_timeout")?;
        match channel.recv(remaining.min(Duration::from_millis(100)))? {
            Input::Timeout => {}
            Input::Message(msg) if msg["jsonrpc"] == "2.0" => {
                if msg.get("method").is_some() {
                    if let Some(id) = msg.get("id") {
                        let response = if msg["method"] == "ping" {
                            json!({"jsonrpc":"2.0","id":id,"result":{}})
                        } else {
                            json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Unsupported client request"}})
                        };
                        channel.send(response)?;
                    }
                } else if msg.get("id") == Some(id)
                    && msg.get("result").is_some() != msg.get("error").is_some()
                {
                    return Ok(Some(msg));
                }
            }
            _ => return Err(UNAVAILABLE),
        }
    }
}

fn command(folder: &Path, spec: &Value) -> DriverResult<Turn> {
    let cmd = spec["command"].as_str().ok_or(INVALID_MCP_CONFIG)?;
    let mut args: Vec<String> =
        serde_json::from_value(spec["args"].clone()).map_err(|_| INVALID_MCP_CONFIG)?;
    let program = resolve_program(folder, cmd, &mut args)?;
    // Pass the MCP stdio environment and explicit settings only. Agent keys
    // and broker control variables must not reach a library process.
    const INHERIT: &[&str] = &[
        "APPDATA",
        "HOMEDRIVE",
        "HOMEPATH",
        "HOME",
        "LANG",
        "LOCALAPPDATA",
        "LOGNAME",
        "PATH",
        "PATHEXT",
        "PROGRAMDATA",
        "PROGRAMFILES",
        "SHELL",
        "SYSTEMDRIVE",
        "SYSTEMROOT",
        "TEMP",
        "TMP",
        "TMPDIR",
        "USER",
        "USERNAME",
        "USERPROFILE",
        "WINDIR",
    ];
    let mut environment: Environment = std::env::vars_os()
        .filter_map(|(name, _)| {
            let name = name.into_string().ok()?;
            (!INHERIT.contains(&name.to_ascii_uppercase().as_str())).then_some((name, None))
        })
        .collect();
    for pair in spec["env"].as_array().ok_or(INVALID_MCP_CONFIG)? {
        let name = pair["name"].as_str().ok_or(INVALID_MCP_CONFIG)?;
        let value = pair["value"].as_str().ok_or(INVALID_MCP_CONFIG)?;
        environment.insert(name.to_owned(), Some(value.to_owned()));
    }
    Ok(Turn {
        program,
        args,
        environment,
        cwd: folder.to_owned(),
        agent: "mcp".to_owned(),
        text: String::new(),
        images: vec![],
        files: vec![],
        mcp_servers: vec![],
        provider: None,
        resume: None,
        model: None,
        mode: None,
        effort: None,
    })
}

fn resolve_program(folder: &Path, command: &str, args: &mut Vec<String>) -> DriverResult<PathBuf> {
    let path = Path::new(command);
    if path.is_absolute() || path.components().count() > 1 {
        return Ok(folder.join(path));
    }
    let path = std::env::var_os("PATH").ok_or(UNAVAILABLE)?;
    let dirs = || std::env::split_paths(&path).filter(|dir| dir.is_absolute());
    // The external agent entry wraps npx in cmd. A host-owned process can
    // start the installed npm CLI directly without invoking a shell.
    if cfg!(windows) && command == "cmd" {
        if args.first().map(String::as_str) != Some("/c")
            || !args.get(1).is_some_and(|v| v.eq_ignore_ascii_case("npx"))
        {
            return Err(OPERATION_RESTRICTED);
        }
        let cli = dirs()
            .map(|dir| dir.join("node_modules/npm/bin/npx-cli.js"))
            .find(|p| p.is_file())
            .ok_or(UNAVAILABLE)?;
        args.splice(..2, [cli.to_str().ok_or(UNAVAILABLE)?.to_owned()]);
        return dirs()
            .map(|dir| dir.join("node.exe"))
            .find(|p| p.is_file())
            .ok_or(UNAVAILABLE);
    }
    let name = if cfg!(windows) && !command.to_ascii_lowercase().ends_with(".exe") {
        format!("{command}.exe")
    } else {
        command.to_owned()
    };
    dirs()
        .map(|dir| dir.join(&name))
        .find(|p| p.is_file())
        .ok_or(UNAVAILABLE)
}
