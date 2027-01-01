//! Headless workspace host for SSH and WSL. Only an authenticated shell can
//! provision a device. A loopback connection alone never grants access.
mod rpc;
#[cfg(test)]
mod tests;
mod wire;

use super::hub::{decode_canonical_x25519_key, derive_host_id};
use super::vault::{is_symlink_or_reparse, read_checked_file, write_file_atomic};
use crate::desktop::{
    account::vault::zero_bytes,
    profile::{BrokerLock, ProfileLock},
};
use crate::transport::channel::StaticKeypair;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    net::{Ipv4Addr, Shutdown, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

type ResultOf<T> = Result<T, &'static str>;
const INVALID: &str = "invalid_request";
const FAILED: &str = "request_failed";
const RESTRICTED: &str = "operation_restricted";
const STOPPED: &str = "daemon_not_running";
const VERSION: &str = env!("CARGO_PKG_VERSION");

fn root() -> ResultOf<PathBuf> {
    let path = std::env::var_os("KETTU_REMOTE_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(|home| PathBuf::from(home).join(".local/share/kettu-remote"))
        })
        .filter(|p| p.is_absolute())
        .ok_or(INVALID)?;
    let mut options = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        options.mode(0o700);
    }
    options.recursive(true).create(&path).map_err(|_| FAILED)?;
    let meta = fs::symlink_metadata(&path).map_err(|_| FAILED)?;
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return Err(RESTRICTED);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
            return Err(RESTRICTED);
        }
    }
    path.canonicalize().map_err(|_| FAILED)
}

fn lock(root: &Path, name: &str) -> ResultOf<File> {
    let path = root.join(name);
    read_checked_file(&path, 0)?;
    File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|_| FAILED)
}

fn identity(root: &Path) -> ResultOf<StaticKeypair> {
    let path = root.join("host.key");
    let mut key = match read_checked_file(&path, 32)? {
        Some(bytes) => bytes,
        None => {
            // Never rotate a damaged or missing identity behind existing pins.
            if root
                .join("listener.json")
                .try_exists()
                .map_err(|_| FAILED)?
            {
                return Err("identity_missing");
            }
            let mut bytes = vec![0; 32];
            getrandom::fill(&mut bytes).map_err(|_| FAILED)?;
            if let Err(e) = write_file_atomic(&path, &bytes) {
                zero_bytes(&mut bytes);
                return Err(e);
            }
            bytes
        }
    };
    let pair = StaticKeypair::from_private_slice(&key).map_err(|_| "invalid_identity");
    zero_bytes(&mut key);
    pair
}

fn device(root: &Path, key: &[u8; 32]) -> ResultOf<Option<String>> {
    let Some(bytes) = read_checked_file(
        &root.join(format!("device-{}.json", derive_host_id(key))),
        4096,
    )?
    else {
        return Ok(None);
    };
    let row: Value = serde_json::from_slice(&bytes).map_err(|_| FAILED)?;
    if row["publicKey"] != STANDARD.encode(key) {
        return Err(RESTRICTED);
    }
    Ok(Some(row["name"].as_str().ok_or(FAILED)?.to_owned()))
}

fn authorize(root: &Path, request: &Value) -> ResultOf<()> {
    if request == &json!({}) {
        return Ok(());
    }
    let d = &request["device"];
    let public = d["publicKey"]
        .as_str()
        .and_then(decode_canonical_x25519_key)
        .filter(|key| *key != [0; 32])
        .ok_or(INVALID)?;
    let name = d["name"]
        .as_str()
        .and_then(crate::transport::session::normalize_device_name)
        .ok_or(INVALID)?;
    if d["kind"] != "desktop" {
        return Err(RESTRICTED);
    }
    let path = root.join(format!("device-{}.json", derive_host_id(&public)));
    write_file_atomic(
        &path,
        json!({"name":name, "publicKey":d["publicKey"]})
            .to_string()
            .as_bytes(),
    )
}

fn endpoint(root: &Path) -> ResultOf<Value> {
    let bytes = read_checked_file(&root.join("listener.json"), 4096)?.ok_or(STOPPED)?;
    let info: Value = serde_json::from_slice(&bytes).map_err(|_| FAILED)?;
    let port = info["port"]
        .as_u64()
        .and_then(|v| u16::try_from(v).ok())
        .filter(|v| *v > 0)
        .ok_or(FAILED)?;
    if info["publicKey"]
        .as_str()
        .and_then(decode_canonical_x25519_key)
        .is_none()
        || info["port"] != port
    {
        return Err(FAILED);
    }
    Ok(info)
}

fn running(root: &Path) -> ResultOf<bool> {
    match lock(root, "server.lock")?.try_lock() {
        Ok(()) => Ok(false),
        Err(fs::TryLockError::WouldBlock) => Ok(true),
        Err(_) => Err(FAILED),
    }
}

fn setup(root: &Path, request: &Value) -> ResultOf<Value> {
    let guard = lock(root, "setup.lock")?;
    guard.lock().map_err(|_| FAILED)?;
    if !running(root)? {
        let mut cmd = Command::new(std::env::current_exe().map_err(|_| FAILED)?);
        cmd.arg("serve")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // Detach the daemon from the short-lived SSH setup session.
            unsafe {
                cmd.pre_exec(|| {
                    if libc::setsid() == -1 {
                        Err(io::Error::last_os_error())
                    } else {
                        Ok(())
                    }
                });
            }
        }
        let mut child = cmd.spawn().map_err(|_| "host_start_failed")?;
        let start = Instant::now();
        loop {
            if child.try_wait().map_err(|_| FAILED)?.is_some() {
                return Err("host_start_failed");
            }
            if running(root)? && endpoint(root).is_ok_and(|info| info["pid"] == child.id()) {
                break;
            }
            if start.elapsed() > Duration::from_secs(10) {
                let _ = child.kill();
                let _ = child.wait();
                return Err("host_start_failed");
            }
            thread::sleep(Duration::from_millis(30));
        }
    }
    let mut info = endpoint(root)?;
    authorize(root, request)?;
    info.as_object_mut().ok_or(FAILED)?.remove("pid");
    Ok(info)
}

fn serve(root: PathBuf) -> ResultOf<()> {
    let server = lock(&root, "server.lock")?;
    server.try_lock().map_err(|_| "already_running")?;
    let profile = root.join("Oinas");
    let _broker = BrokerLock::acquire(&profile)?;
    let _profile = ProfileLock::acquire(&profile)?;
    let key = identity(&root)?;
    let port = match endpoint(&root) {
        Ok(info) if info["publicKey"] == STANDARD.encode(key.public_key()) => {
            info["port"].as_u64().ok_or(FAILED)? as u16
        }
        Err(STOPPED) => 0,
        _ => return Err("invalid_identity"),
    };
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).map_err(|_| "bind_failed")?;
    let port = listener.local_addr().map_err(|_| FAILED)?.port();
    let host = Arc::new(wire::Host::new(root.clone(), key));
    let info = json!({"name":host.name,"platform":wire::platform(),"version":VERSION,
        "publicKey":STANDARD.encode(host.key.public_key()), "port":port, "service":false, "pid":std::process::id()});
    write_file_atomic(&root.join("listener.json"), info.to_string().as_bytes())?;
    for incoming in listener.incoming() {
        let stream = match incoming {
            Ok(stream) => stream,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::ConnectionAborted
                ) =>
            {
                continue;
            }
            Err(_) => return Err("accept_failed"),
        };
        if Arc::strong_count(&host) >= 33 {
            continue;
        }
        let host = host.clone();
        thread::Builder::new()
            .name("remote-peer".into())
            .spawn(move || {
                // Framing and authentication failures terminate just this peer.
                let _ = wire::session(host, stream);
            })
            .map_err(|_| FAILED)?;
    }
    Ok(())
}

fn bridge(root: &Path, port: u16) -> ResultOf<()> {
    // A cached WSL route may outlive its distribution. Wake only a known
    // listener and never register a device during a reconnect.
    if endpoint(root)?["port"] != port
        || (!running(root)? && setup(root, &json!({}))?["port"] != port)
    {
        return Err(STOPPED);
    }
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).map_err(|_| STOPPED)?;
    let mut input = stream.try_clone().map_err(|_| FAILED)?;
    thread::spawn(move || {
        let _ = io::copy(&mut io::stdin().lock(), &mut input);
        let _ = input.shutdown(Shutdown::Write);
    });
    let mut out = io::stdout().lock();
    // Noise frames have no line terminator. The peer waits for the handshake
    // reply before sending any further bytes.
    let mut buffer = [0u8; 32 * 1024];
    loop {
        let count = stream.read(&mut buffer).map_err(|_| FAILED)?;
        if count == 0 {
            break;
        }
        out.write_all(&buffer[..count])
            .and_then(|_| out.flush())
            .map_err(|_| FAILED)?;
    }
    Ok(())
}

pub fn run(args: Vec<String>) -> ResultOf<()> {
    match args.as_slice() {
        [arg] if arg == "--version" => println!("{VERSION}"),
        [arg] if arg == "serve" => return serve(root()?),
        [arg] if arg == "status" => {
            if !running(&root()?)? {
                return Err(STOPPED);
            }
            println!("kettu-remote is running in the foreground");
        }
        [arg, payload] if arg == "ssh-setup" && payload.len() <= 4096 => {
            let request = serde_json::from_str(payload).map_err(|_| INVALID)?;
            println!("{}", setup(&root()?, &request)?);
        }
        [arg, port] if arg == "bridge" => {
            return bridge(&root()?, port.parse().map_err(|_| INVALID)?);
        }
        [arg, id]
            if arg == "revoke" && id.len() == 32 && id.bytes().all(|v| v.is_ascii_hexdigit()) =>
        {
            fs::remove_file(root()?.join(format!("device-{id}.json"))).map_err(|_| FAILED)?;
        }
        _ => return Err(INVALID),
    }
    Ok(())
}
