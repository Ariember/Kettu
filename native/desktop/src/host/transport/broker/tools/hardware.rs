//! Local hardware stays behind a visible, single-use approval. Requests never
//! forward an agent-selected executable, environment, driver method or host.
mod computer;
pub(in super::super) use computer::driver_status;
pub(super) mod device;
#[cfg(all(test, windows))]
mod tests;
use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Mutex;
use std::time::Instant;

pub(super) fn schema(name: &str) -> Option<Value> {
    computer::schema(name).or_else(|| device::schema(name))
}

fn object(fields: Value, required: Vec<&str>) -> Value {
    json!({"type":"object","properties":fields,"required":required,"additionalProperties":false})
}

fn regular(path: &Path, directory: bool) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|metadata| {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 0x400 != 0 {
                return false;
            }
        }
        if directory {
            metadata.is_dir()
        } else {
            metadata.is_file() && metadata.len() > 0
        }
    })
}

// Validate ancestors first so probing an SDK cannot follow a junction to a share.
fn local_directory(dir: &Path) -> bool {
    use std::path::Component;
    if !dir.is_absolute() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if !matches!(dir.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        {
            return false;
        }
    }
    let mut path = PathBuf::new();
    for component in dir.components() {
        match component {
            Component::ParentDir => return false,
            Component::Normal(name) => {
                if name
                    .to_str()
                    .is_none_or(|s| s.contains(':') || s.ends_with(['.', ' ']))
                {
                    return false;
                }
                path.push(name);
                if !regular(&path, true) {
                    return false;
                }
            }
            _ => path.push(component),
        }
    }
    true
}

fn command(exe: &Path) -> ResultOf<Command> {
    if !exe.parent().is_some_and(local_directory) || !regular(exe, false) {
        return Err("driver_unavailable");
    }
    let mut cmd = Command::new(exe);
    cmd.current_dir(exe.parent().ok_or("driver_unavailable")?)
        .env_clear();
    for key in [
        "SYSTEMROOT",
        "WINDIR",
        "TEMP",
        "TMP",
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
        "HOMEDRIVE",
        "HOMEPATH",
        "LANG",
    ] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    Ok(cmd)
}

fn execute<T: Send + 'static>(
    mut cmd: Command,
    cancel: &CancelToken,
    one_shot: bool,
    exchange: impl FnOnce(ChildStdin, ChildStdout) -> ResultOf<T> + Send + 'static,
) -> ResultOf<T> {
    if cancel.is_cancelled() {
        return Err("cancelled");
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "driver_unavailable")?;
    let input = child.stdin.take().unwrap();
    let output = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::sync_channel(1);
    let start = Instant::now();
    let res = if std::thread::Builder::new()
        .name("desktop-tool-io".into())
        .spawn(move || {
            let _ = tx.send(exchange(input, output));
        })
        .is_err()
    {
        Err("driver_unavailable")
    } else {
        loop {
            if cancel.is_cancelled() {
                break Err("cancelled");
            }
            if start.elapsed() >= Duration::from_secs(45) {
                break Err("driver_timeout");
            }
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(v) => break v,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => break Err("driver_disconnected"),
            }
        }
    };
    if one_shot && res.is_ok() {
        while !cancel.is_cancelled() && start.elapsed() < Duration::from_secs(45) {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return res,
                Ok(Some(_)) => return Err("device_action_failed"),
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(_) => break,
            }
        }
        let _ = child.kill();
        let _ = child.wait();
        return Err(if cancel.is_cancelled() {
            "cancelled"
        } else {
            "driver_timeout"
        });
    }
    let _ = child.kill();
    let _ = child.wait();
    res
}

pub(super) fn prepare(
    local: &mut Local,
    scope: terminal::Scope,
    resume: &Resume,
    responses: &Sender<Event>,
    generation: u64,
    cancel: CancelToken,
    name: &str,
    mut args: Value,
) -> ResultOf<Deferred> {
    let computer = name.starts_with("computer_");
    let settings = local
        .raw
        .get("computerUse")
        .or_else(|| local.raw.pointer("/desktopPreferences/computerUse"))
        .cloned()
        .unwrap_or(Value::Null);
    let target = if computer {
        computer::target(&args, &settings)?
    } else {
        device::target(&args)?
    };
    let leases = local.tool_state.devices.clone();
    let computer_owner = if computer {
        let (session, agent, _, _) = local.turns.grant(generation).ok_or("session_closed")?;
        if scope.session.as_deref() != Some(session) {
            return Err("operation_restricted");
        }
        Some(local.computer.owner(session, agent, responses)?)
    } else {
        None
    };
    let device_owner = if !computer && !target.is_empty() {
        let (session, agent, _, _) = local.turns.grant(generation).ok_or("session_closed")?;
        if scope.session.as_deref() != Some(session) {
            return Err("operation_restricted");
        }
        Some(local.devices.owner(
            session,
            agent,
            &format!("android:{target}"),
            &cancel,
            responses,
        )?)
    } else {
        None
    };
    let owner = scope.clone();
    let device_cancel =
        (!computer && !target.is_empty()).then(|| leases.track_cancel(&target, &owner, &cancel));
    if name == "device_logs" {
        args["app"] = json!(leases.app(&target, &owner)?);
    }
    let mut shown = args.clone();
    if let Some(text) = args["text"].as_str() {
        shown["text"] = json!(format!("{} characters", text.chars().count()))
    }
    let title = if computer {
        "Allow one computer action"
    } else {
        "Allow one device action"
    };
    let detail = format!("{name}\n{target}\n{shown}");
    let tool = name.to_owned();
    let pending = if matches!(name, "device_list" | "computer_list_apps") {
        None
    } else {
        let session = scope.session.clone();
        let expected = settings.clone();
        Some(local.turns.ask_action(
            generation,
            title.into(),
            detail,
            resume,
            responses,
            cancel.clone(),
            Box::new(move |local, path, resume, workspace, _| {
                let (id, agent, _, mode) = local.turns.grant(generation).ok_or("session_closed")?;
                if Some(id) != session.as_deref()
                    || !can_dispatch(agent, mode)
                    || workspace.directory.tool_scope(id, resume)? != scope
                    || !market::native_tools(path, &local.raw, agent)?
                        .is_some_and(|tools| tools.iter().any(|t| t["name"] == tool))
                    || computer
                        && local
                            .raw
                            .get("computerUse")
                            .or_else(|| local.raw.pointer("/desktopPreferences/computerUse"))
                            != Some(&expected)
                {
                    return Err("operation_restricted");
                }
                Ok(Value::Null)
            }),
        )?)
    };
    let name = name.to_owned();
    Ok(Box::new(move || {
        let _device_cancel = device_cancel;
        if let Some(rx) = pending
            && let Err(code) = await_action(rx, &cancel)
        {
            return result(Err(code));
        }
        static EXCLUSIVE: Mutex<()> = Mutex::new(());
        let Ok(_guard) = EXCLUSIVE.try_lock() else {
            return result(Err("device_busy"));
        };
        match if let Some(computer_owner) = computer_owner {
            computer::run(&name, args, &target, settings, &cancel, computer_owner)
        } else {
            device::run(&name, args, &target, &cancel, leases, owner, device_owner)
        } {
            Ok(v) => Ok(v),
            Err(code) => result(Err(code)),
        }
    }))
}
