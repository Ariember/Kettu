use super::super::super::computer as broker_computer;
use super::*;
use sha2::{Digest, Sha256};
use std::fs;

pub(super) fn schema(name: &str) -> Option<Value> {
    let positive = json!({"type":"integer","minimum":1,"maximum":4294967295u64});
    let coordinate = json!({"type":"number","minimum":0,"maximum":65535});
    let flag = json!({"type":"boolean"});
    let button = json!({"type":"string","enum":["left","right","middle"]});
    let key = json!({"type":"string","minLength":1,"maxLength":30});
    let (mut props, mut required) = match name {
        "computer_list_apps" => return Some(object(json!({}), vec![])),
        "computer_list_windows" => {
            return Some(object(
                json!({"pid":positive,"on_screen_only":flag}),
                vec!["pid"],
            ));
        }
        "computer_get_window_state" => (
            json!({"include_screenshot":flag,"include_accessibility_tree":flag,
            "query":{"type":"string","maxLength":200},"max_elements":{"type":"integer","minimum":1,"maximum":2000},
            "max_depth":{"type":"integer","minimum":1,"maximum":100}}),
            vec![],
        ),
        "computer_click" => (
            json!({"x":coordinate,"y":coordinate,"button":button,"count":{"type":"integer","minimum":1,"maximum":3}}),
            vec!["x", "y"],
        ),
        "computer_type_text" => (
            json!({"text":{"type":"string","minLength":1,"maxLength":20000}}),
            vec!["text"],
        ),
        "computer_press_key" => (
            json!({"key":key,"modifiers":{"type":"array","maxItems":4,"items":{"type":"string","enum":["ctrl","alt","shift"]}}}),
            vec!["key"],
        ),
        "computer_hotkey" => (
            json!({"keys":{"type":"array","minItems":2,"maxItems":5,"items":key}}),
            vec!["keys"],
        ),
        "computer_scroll" => (
            json!({"x":coordinate,"y":coordinate,"direction":{"type":"string","enum":["up","down","left","right"]},
            "amount":{"type":"integer","minimum":1,"maximum":50},"by":{"type":"string","enum":["line","page"]}}),
            vec!["x", "y", "direction"],
        ),
        "computer_drag" => (
            json!({"from_x":coordinate,"from_y":coordinate,"to_x":coordinate,"to_y":coordinate,"button":button,
            "duration_ms":{"type":"integer","minimum":0,"maximum":10000},"steps":{"type":"integer","minimum":1,"maximum":200}}),
            vec!["from_x", "from_y", "to_x", "to_y"],
        ),
        "computer_invoke_menu" => (
            json!({"path":{"type":"array","minItems":1,"maxItems":10,"items":{"type":"string","minLength":1,"maxLength":200}}}),
            vec!["path"],
        ),
        _ => return None,
    };
    props["pid"] = positive.clone();
    props["window_id"] = positive;
    required.extend(["pid", "window_id"]);
    Some(object(props, required))
}

fn allowed(name: &str, id: &str, settings: &Value) -> bool {
    broker_computer::app_allowed(name, id, settings)
}

fn process_image(pid: u32) -> ResultOf<String> {
    broker_computer::process_image(pid)
}

fn check_keys(args: &Value) -> ResultOf<()> {
    let keys: Vec<_> = ["modifiers", "keys", "path"]
        .iter()
        .flat_map(|k| args[*k].as_array().into_iter().flatten())
        .chain(args.get("key"))
        .filter_map(Value::as_str)
        .map(|k| k.trim().to_lowercase())
        .collect();
    if args.get("path").is_some() {
        let item = keys.last().ok_or("invalid_request")?;
        if [
            "quit",
            "exit",
            "log out",
            "logout",
            "sign out",
            "shut down",
            "restart",
            "lock screen",
            "force quit",
            "empty trash",
            "empty bin",
            "\u{9000}\u{51fa}",
            "\u{6ce8}\u{9500}",
            "\u{767b}\u{51fa}",
            "\u{5173}\u{673a}",
            "\u{91cd}\u{65b0}\u{542f}\u{52a8}",
            "\u{9501}\u{5b9a}\u{5c4f}\u{5e55}",
            "\u{5f3a}\u{5236}\u{9000}\u{51fa}",
            "\u{6e05}\u{5012}\u{5e9f}\u{7eb8}\u{7bd3}",
        ]
        .iter()
        .any(|v| item.starts_with(v))
        {
            return Err("operation_restricted");
        }
    } else if !keys.is_empty() {
        let (last, mods) = keys.split_last().ok_or("invalid_request")?;
        if mods
            .iter()
            .any(|m| !matches!(m.as_str(), "ctrl" | "alt" | "shift"))
            || last.is_empty()
            || !last.bytes().all(|b| b.is_ascii_alphanumeric())
            || matches!(
                last.as_str(),
                "cmd" | "windows" | "win" | "meta" | "super" | "command" | "ctrl" | "alt" | "shift"
            )
            || mods.iter().any(|m| m == "alt") && last == "f4"
            || mods.iter().any(|m| m == "ctrl")
                && (last == "q"
                    || mods.iter().any(|m| m == "alt")
                        && matches!(
                            last.as_str(),
                            "delete" | "del" | "backspace" | "forwarddelete"
                        )
                    || mods.iter().any(|m| m == "shift")
                        && matches!(last.as_str(), "escape" | "esc"))
        {
            return Err("operation_restricted");
        }
    }
    Ok(())
}

pub(super) fn target(args: &Value, settings: &Value) -> ResultOf<String> {
    if settings["enabled"] != true {
        return Err("operation_restricted");
    }
    check_keys(args)?;
    let Some(pid) = args["pid"].as_u64() else {
        return Ok(String::new());
    };
    if pid == u64::from(std::process::id()) {
        return Err("operation_restricted");
    }
    let pid32 = u32::try_from(pid).map_err(|_| "invalid_request")?;
    let path = process_image(pid32)?;
    let id = Path::new(&path)
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("invalid_result")?;
    if !allowed("", id, settings) {
        return Err("operation_restricted");
    }
    #[cfg(windows)]
    if let Some(window) = args["window_id"].as_u64()
        && !broker_computer::window_matches_pid(window, pid32)
    {
        return Err("operation_restricted");
    }
    Ok(path)
}

fn verify(root: &Path) -> ResultOf<PathBuf> {
    let unavailable = "computer_driver_unavailable";
    let file = |path: &Path, limit: u64| -> ResultOf<fs::File> {
        if !regular(path, false) {
            return Err(unavailable);
        }
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(1);
        }
        let file = options.open(path).map_err(|_| unavailable)?;
        if file.metadata().map_err(|_| unavailable)?.len() > limit {
            return Err(unavailable);
        }
        Ok(file)
    };
    let stamp = |name, limit| -> ResultOf<String> {
        let mut value = String::new();
        file(&root.join(name), limit)?
            .take(limit + 1)
            .read_to_string(&mut value)
            .map_err(|_| unavailable)?;
        Ok(value)
    };
    if !local_directory(root) {
        return Err(unavailable);
    }
    let release = include_str!("../../../../../../../../tools/install/cua-driver-release.mjs")
        .replace("\r\n", "\n");
    let version = release
        .split_once("export const VERSION = '")
        .and_then(|(_, s)| s.split_once('\''))
        .ok_or(unavailable)?
        .0;
    let platform = if cfg!(target_arch = "aarch64") {
        "win32-arm64"
    } else {
        "win32-x64"
    };
    if stamp("version", 256)? != format!("{version} {platform}\n") {
        return Err(unavailable);
    }
    let program = root.join("cua-driver.exe");
    for name in ["LICENSE.md", "THIRD_PARTY_NOTICES.md", "cua-driver.exe"] {
        let limit = if name == "cua-driver.exe" { 256 } else { 16 } * 1024 * 1024;
        let mut digest = Sha256::new();
        let mut input = file(&root.join(name), limit)?.take(limit + 1);
        if std::io::copy(&mut input, &mut digest).map_err(|_| unavailable)? > limit {
            return Err(unavailable);
        }
        let sum = format!("{:x}", digest.finalize());
        if name == "cua-driver.exe" {
            if stamp("binary.sha256", 128)?.trim() != sum {
                return Err(unavailable);
            }
        } else if !release.contains(&format!("file: '{name}',\n    sha256: '{sum}'")) {
            return Err(unavailable);
        }
    }
    Ok(program)
}

fn driver_root() -> ResultOf<PathBuf> {
    if !cfg!(windows) {
        return Err("computer_driver_unavailable");
    }
    let folder = if cfg!(feature = "bundled-host") {
        std::env::current_exe()
            .map_err(|_| "driver_unavailable")?
            .parent()
            .ok_or("driver_unavailable")?
            .join("runtime/cua-driver")
    } else {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .ok_or("computer_driver_unavailable")?
            .join("resources/cua-driver")
    };
    Ok(folder)
}

pub(in super::super::super) fn driver_status() -> (bool, bool) {
    let Ok(folder) = driver_root() else {
        return (false, false);
    };
    if !folder.join("cua-driver.exe").exists() {
        return (false, false);
    }
    let verified = verify(&folder).is_ok();
    (verified, !verified)
}

fn driver() -> ResultOf<Command> {
    let mut cmd = command(&verify(&driver_root()?)?)?;
    cmd.args(["mcp", "--direct", "--legacy-mcp", "--no-overlay"])
        .env("CUA_DRIVER_EMBEDDED", "1")
        .env("DO_NOT_TRACK", "1")
        .env("CUA_DRIVER_RS_UPDATE_CHECK", "false")
        .env("CUA_DRIVER_DISABLE_UNRESTRICTED", "1");
    Ok(cmd)
}

struct Rpc(ChildStdin, BufReader<ChildStdout>);
impl Rpc {
    fn initialize(input: ChildStdin, output: ChildStdout) -> ResultOf<Self> {
        let mut rpc = Rpc(input, BufReader::new(output));
        rpc.request(1,"initialize",json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"Oinas","version":env!("CARGO_PKG_VERSION")}}))?;
        rpc.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))?;
        Ok(rpc)
    }
    fn send(&mut self, request: Value) -> ResultOf<()> {
        writeln!(self.0, "{request}")
            .and_then(|_| self.0.flush())
            .map_err(|_| "driver_disconnected")
    }
    fn request(&mut self, id: u64, method: &str, params: Value) -> ResultOf<Value> {
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))?;
        loop {
            let mut line = String::new();
            if self
                .1
                .by_ref()
                .take(16 * 1024 * 1024)
                .read_line(&mut line)
                .map_err(|_| "driver_disconnected")?
                == 0
                || !line.ends_with('\n')
            {
                return Err("driver_disconnected");
            }
            let mut data: Value = serde_json::from_str(&line).map_err(|_| "invalid_result")?;
            if data["id"] == id {
                if data["result"].is_null() || data["result"]["isError"] == true {
                    return Err("computer_action_failed");
                }
                return Ok(data["result"].take());
            }
        }
    }
}

pub(super) fn run(
    name: &str,
    args: Value,
    identity: &str,
    settings: Value,
    cancel: &CancelToken,
    owner: broker_computer::Owner,
) -> ResultOf<Value> {
    connected_with_runtime(
        driver()?,
        name,
        args,
        identity,
        settings,
        cancel,
        Some(owner),
    )
}

#[cfg(all(test, windows))]
pub(super) fn connected(
    cmd: Command,
    name: &str,
    args: Value,
    identity: &str,
    settings: Value,
    cancel: &CancelToken,
) -> ResultOf<Value> {
    connected_with_runtime(cmd, name, args, identity, settings, cancel, None)
}

fn connected_with_runtime(
    cmd: Command,
    name: &str,
    mut args: Value,
    identity: &str,
    settings: Value,
    cancel: &CancelToken,
    owner: Option<broker_computer::Owner>,
) -> ResultOf<Value> {
    let method = name
        .strip_prefix("computer_")
        .ok_or("unsupported_op")?
        .to_string();
    let is_list_apps = method == "list_apps";
    let guard = match owner.as_ref() {
        Some(owner) => {
            let guard = owner.runtime.begin_execution(cancel, !is_list_apps)?;
            if !owner.current() {
                return Err("cancelled");
            }
            Some(guard)
        }
        None => None,
    };
    let start_epoch = guard.as_ref().map(broker_computer::ExecutionGuard::epoch);
    let approved = identity.to_string();
    let token = cancel.clone();
    let outcome = execute(cmd, cancel, false, move |input, output| {
        let mut rpc = Rpc::initialize(input, output)?;
        let apps = rpc.request(2, "tools/call", json!({"name":"list_apps","arguments":{}}))?;
        let mut list = vec![];
        let mut matched: Option<(u32, String, String, String)> = None;
        for app in apps["structuredContent"]["apps"]
            .as_array()
            .ok_or("invalid_result")?
        {
            let (Some(pid), Some(name)) = (app["pid"].as_u64(), app["name"].as_str()) else {
                continue;
            };
            if app["running"] == false || pid == 0 {
                continue;
            }
            let launch_path = app["launch_path"].as_str().unwrap_or("");
            let id = Path::new(launch_path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_lowercase();
            let available = pid != u64::from(std::process::id()) && allowed(name, &id, &settings);
            list.push(json!({"name":name,"pid":pid,"id":id,"available":available}));
            if args["pid"] == pid
                && available
                && app["launch_path"]
                    .as_str()
                    .is_some_and(|path| path.eq_ignore_ascii_case(&approved))
                && let Ok(pid32) = u32::try_from(pid)
            {
                matched = Some((pid32, name.to_owned(), id, launch_path.to_owned()));
            }
        }
        if method == "list_apps" {
            return result(Ok(json!({"apps":list}))).map_err(|_| "invalid_result");
        }
        let Some((pid, app_name, app_id, app_path)) = matched else {
            return Err("operation_restricted");
        };
        if approved != target(&args, &settings)? || token.is_cancelled() {
            return Err("operation_restricted");
        }
        if let (Some(owner), Some(epoch)) = (owner.as_ref(), start_epoch) {
            let rt = &owner.runtime;
            if rt.was_interrupted(epoch) {
                return Err("cancelled");
            }
            let window = args["window_id"]
                .as_u64()
                .filter(|&wid| wid > 0)
                .map(|wid| broker_computer::WindowRef {
                    pid,
                    id: wid,
                    title: broker_computer::window_title(wid),
                });
            rt.record_hardware_hold(
                epoch,
                &owner.session,
                &owner.agent,
                app_name,
                app_id,
                app_path,
                window,
            )?;
        }
        if !matches!(method.as_str(), "get_window_state" | "list_windows") {
            args["delivery_mode"] = json!("background");
            if method != "invoke_menu" {
                let pid = args["pid"].take();
                let window = args["window_id"].take();
                let map = args.as_object_mut().ok_or("invalid_request")?;
                map.remove("pid");
                map.remove("window_id");
                args["target"] = json!({"kind":"window","pid":pid,"window_id":window});
            }
        }
        let mut value = rpc.request(3, "tools/call", json!({"name":method,"arguments":args}))?;
        let content = value["content"].as_array_mut().ok_or("invalid_result")?;
        content.retain(|v| matches!(v["type"].as_str(), Some("text" | "image")));
        for item in content.iter_mut() {
            if let Some(text) = item["text"].as_str() {
                item["text"] =
                    json!(kettu_host_core::desktop::runtime::builtin::redact_tool_text(text));
            }
        }
        Ok(json!({"content":content}))
    });
    drop(guard);
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn driver_blocks_user_exclusions_unsafe_shortcuts_and_unknown_builds() {
        let prefs = json!({"blockedApps":[{"id":"forbidden.exe"}]});
        for id in [
            "cmd.exe",
            "systemsettings.exe",
            "Oinas.exe",
            "FORBIDDEN.exe",
            "chrome.exe",
            "1password.exe",
        ] {
            assert!(!allowed("", id, &prefs))
        }
        assert!(allowed("Notes", "notepad.exe", &prefs));
        for input in [
            json!({"keys":["alt","F4"]}),
            json!({"key":"esc","modifiers":["shift","ctrl"]}),
            json!({"path":["File","Exit"]}),
        ] {
            assert_eq!(check_keys(&input), Err("operation_restricted"))
        }
        assert!(check_keys(&json!({"keys":["ctrl","s"]})).is_ok());
        assert!(verify(tempfile::tempdir().unwrap().path()).is_err());
    }
}
