//! One private conversion lease per supervised agent process. The bridge
//! receives its upstream key through stdin and is stopped with the turn.
use super::*;
use crate::desktop::bridge_install::{DiskInspection, InstallConfig, inspect_installed_bridge};
use std::{
    io::{BufRead, BufReader, Read, Write},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

const ERROR: &str = "protocol_conversion_failed";

pub(crate) struct Lease {
    child: Child,
    reader: Option<thread::JoinHandle<()>>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

#[derive(Clone)]
pub(super) struct Route {
    config: InstallConfig,
    request: Value,
}

impl Route {
    pub fn new(
        profile: &Path,
        agent_protocol: &str,
        upstream: &str,
        p: &Value,
        key: Option<&str>,
    ) -> ResultOf<Self> {
        let config = InstallConfig::for_local(
            profile,
            env!("CARGO_PKG_VERSION"),
            &Value::Null,
            &Value::Null,
        );
        let url = endpoint(&p["endpoints"][upstream])?;
        let wire = |protocol: &str| match protocol {
            "chat" => Ok("openai"),
            "anthropic" => Ok("claude"),
            "gemini" => Ok("gemini"),
            "responses" => Ok("openai-response"),
            _ => Err(ERROR),
        };
        let request = json!({
            "type":"lease_set", "upstreamUrl":url.as_str().trim_end_matches('/'),
            "agentProtocol":wire(agent_protocol)?, "upstreamProtocol":wire(upstream)?,
            "authKind":p["authKind"], "apiKey":key, "headers":p["headers"]
        });
        Ok(Self { config, request })
    }

    pub fn acquire(&self, entry: &mut Value) -> ResultOf<Lease> {
        let DiskInspection::Ok(binary) = inspect_installed_bridge(&self.config) else {
            return Err("provider_bridge_unavailable");
        };
        let mut cmd = Command::new(&binary.binary_path);
        cmd.current_dir(binary.binary_path.parent().ok_or(ERROR)?)
            .args(["--host", "127.0.0.1", "--port", "0"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        let mut lease = Lease {
            child: cmd.spawn().map_err(|_| ERROR)?,
            reader: None,
        };
        let mut stdout = BufReader::new(lease.child.stdout.take().ok_or(ERROR)?);
        let (sender, receiver) = mpsc::channel();
        lease.reader = Some(
            thread::Builder::new()
                .name("provider-bridge".into())
                .spawn(move || {
                    let mut line = Vec::new();
                    if stdout
                        .by_ref()
                        .take(4096)
                        .read_until(b'\n', &mut line)
                        .is_ok()
                        && line.ends_with(b"\n")
                        && let Ok(message) = serde_json::from_slice::<Value>(&line)
                        && message["type"] == "ready"
                        && message["host"] == "127.0.0.1"
                        && let Some(port) =
                            message["port"].as_u64().filter(|v| (1..=65535).contains(v))
                    {
                        let _ = sender.send(port);
                    }
                    drop(sender);
                    let _ = std::io::copy(&mut stdout, &mut std::io::sink());
                })
                .map_err(|_| ERROR)?,
        );
        let port = receiver
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| ERROR)?;
        let mut bytes = [0u8; 24];
        getrandom::fill(&mut bytes).map_err(|_| ERROR)?;
        let token = format!(
            "kpb_{}",
            bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
        );
        let mut request = self.request.clone();
        request["token"] = json!(token);
        let stdin = lease.child.stdin.as_mut().ok_or(ERROR)?;
        writeln!(stdin, "{request}").map_err(|_| ERROR)?;
        stdin.flush().map_err(|_| ERROR)?;
        entry["base_url"] = json!(format!("http://127.0.0.1:{port}/v1"));
        entry["experimental_bearer_token"] = json!(token);
        Ok(lease)
    }
}
