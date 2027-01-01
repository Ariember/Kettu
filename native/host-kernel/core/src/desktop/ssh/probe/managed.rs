//! Managed SSH checks run in a dedicated worker. Verify every hop before
//! client authentication, and bind the result to the original vault snapshot.
mod auth;
mod dialogue;
#[cfg(test)]
mod tests;

use super::*;
use crate::desktop::ssh::{
    binding::ManagedRoute,
    keys, remote,
    secrets::SecretCipher,
    vault::{self, VaultDocument},
};
use auth::Login;
pub use dialogue::Dialogue;
use russh::{
    client::{self, KeyboardInteractiveAuthResponse},
    keys::{HashAlg, PublicKey, PublicKeyOrCertificate},
};
use std::sync::{Arc, Mutex};

const INVALID: &str = "invalid_request";
const FAILED: &str = "request_failed";
const RESTRICTED: &str = "operation_restricted";
const TIMEOUT: Duration = Duration::from_secs(15);
type Connection = client::Handle<Verifier>;

fn runtime() -> Result<tokio::runtime::Runtime, &'static str> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| FAILED)
}

fn guard(action: &str, body: &Map<String, Value>) -> Result<(), &'static str> {
    remote::validate_ssh_runtime_action(action, body)
}

pub(in crate::desktop::ssh) fn list_agent_keys(
    body: &Map<String, Value>,
) -> Result<Value, &'static str> {
    auth::list(body)
}

fn unique<'a>(items: &'a [Value], id: &str) -> Result<&'a Value, &'static str> {
    let mut entries = items.iter().filter(|v| v["id"] == id);
    let row = entries.next().ok_or("not_found")?;
    if id.trim().is_empty() || entries.next().is_some() || row.as_object().is_none_or(is_deleted) {
        return Err(CONFLICT);
    }
    Ok(row)
}

fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

fn clean(raw: &str, limit: usize) -> String {
    static ESC: OnceLock<Regex> = OnceLock::new();
    let escape=ESC.get_or_init(||Regex::new(r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)?|[@-_])|[\p{Cc}\p{Cf}\p{Co}\p{Default_Ignorable_Code_Point}]").unwrap());
    let raw = &raw[..raw.floor_char_boundary(raw.len().min(limit * 8))];
    escape.replace_all(raw, "").chars().take(limit).collect()
}

#[derive(Clone, PartialEq)]
struct Pin {
    algorithm: String,
    fingerprint: String,
}

struct Verifier {
    expected: Option<Pin>,
    observed: Arc<Mutex<Option<Pin>>>,
}

impl client::Handler for Verifier {
    type Error = russh::Error;
    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            return Ok(false);
        };
        let actual = Pin {
            algorithm: key.algorithm().as_str().to_owned(),
            fingerprint: fingerprint(key),
        };
        let matches = self.expected.as_ref() == Some(&actual);
        *self.observed.lock().unwrap_or_else(|e| e.into_inner()) = Some(actual);
        Ok(matches)
    }
}

struct Hop {
    result: SshTestResult,
    login: Login,
    pin: Option<Pin>,
}

impl Hop {
    fn new(server: &Map<String, Value>, login: Login) -> Result<Self, &'static str> {
        let (result, pin) = Self::inspect(server)?;
        Ok(Self { result, login, pin })
    }

    fn inspect(server: &Map<String, Value>) -> Result<(SshTestResult, Option<Pin>), &'static str> {
        let result = SshTestResult::base(server, None)?;
        if !is_valid_ssh_host(&result.host)
            || result.host.contains('%')
            || !is_valid_ssh_username(&result.username)
            || json_i64_opt(server.get("port")) != Some(i64::from(result.port))
            || server.get("signIn").is_some_and(|v| v != "credential")
            || server
                .get("jumpServerId")
                .is_some_and(|v| !v.is_null() && !v.is_string())
            || ["proxyJump", "syncCredentialIssue"]
                .iter()
                .any(|k| server.get(*k).is_some_and(|v| !v.is_null()))
        {
            return Err(RESTRICTED);
        }
        let pin = if let Some(p) = server.get("hostKey").filter(|v| !v.is_null()) {
            let algorithm = p["algorithm"].as_str().ok_or(INVALID)?;
            let fingerprint = p["fingerprint"].as_str().ok_or(INVALID)?;
            if !vault::is_valid_host_key_digest(algorithm, fingerprint)
                || (!p["trustSource"].is_null() && p["trustSource"] != "vault")
            {
                return Err(RESTRICTED);
            }
            Some(Pin {
                algorithm: algorithm.to_owned(),
                fingerprint: fingerprint.to_owned(),
            })
        } else {
            None
        };
        Ok((result, pin))
    }

    async fn connect(&mut self, prev: Option<&Connection>) -> Result<Connection, &'static str> {
        let observed = Arc::new(Mutex::new(None));
        let verifier = Verifier {
            expected: self.pin.clone(),
            observed: observed.clone(),
        };
        let mut config = client::Config::default();
        if let Some(pin) = &self.pin {
            // A server can advertise several valid host keys. Prefer the pinned one.
            config.preferred.key.to_mut().sort_by_key(|alg| {
                !(alg.as_str() == pin.algorithm
                    || (pin.algorithm == "ssh-rsa" && alg.as_str().starts_with("rsa-sha2-")))
            });
        }
        let endpoint = &self.result;
        let handle = if let Some(prev) = prev {
            let tunnel = prev
                .channel_open_direct_tcpip(&endpoint.host, u32::from(endpoint.port), "127.0.0.1", 0)
                .await
                .map_err(|_| "jump_failed")?;
            client::connect_stream(Arc::new(config), tunnel.into_stream(), verifier).await
        } else {
            client::connect(
                Arc::new(config),
                (endpoint.host.as_str(), endpoint.port),
                verifier,
            )
            .await
        };
        let actual = observed
            .lock()
            .map_err(|_| FAILED)?
            .clone()
            .ok_or("unreachable")?;
        self.result.algorithm = Some(actual.algorithm.clone());
        self.result.fingerprint = Some(actual.fingerprint.clone());
        let expected = self.pin.as_ref().ok_or("new_fingerprint")?;
        if expected != &actual {
            self.result.expected_algorithm = Some(expected.algorithm.clone());
            self.result.expected_fingerprint = Some(expected.fingerprint.clone());
            return Err("host_key_changed");
        }
        self.result.trust_source = Some("vault");
        handle.map_err(|_| "unreachable")
    }

    async fn authenticate(
        &self,
        connection: &mut Connection,
        probe: &Check<'_>,
        jump_for: Option<&str>,
    ) -> Result<(), &'static str> {
        let user = &self.result.username;
        probe.current()?;
        if tokio::time::timeout(TIMEOUT, self.login.try_login(connection, user))
            .await
            .map_err(|_| "timeout")??
        {
            return Ok(());
        }
        if !probe.interactive {
            return Err("auth_failed");
        }
        let mut response = tokio::time::timeout(
            TIMEOUT,
            connection.authenticate_keyboard_interactive_start(user, None),
        )
        .await
        .map_err(|_| "timeout")?
        .map_err(|_| "auth_failed")?;
        if matches!(self.login, Login::Interactive)
            && let KeyboardInteractiveAuthResponse::Failure {
                remaining_methods, ..
            } = &response
            && remaining_methods.contains(&russh::MethodKind::Password)
        {
            let mut ask = json!({
                "round":1,"server":clean(&self.result.alias,200),
                "address":format!("{}@{}:{}",user,self.result.host,self.result.port),
                "sessionId":null,"title":"SSH","instructions":"",
                "prompts":[{"text":"Password","echo":false}]
            });
            if let Some(alias) = jump_for {
                ask["jumpFor"] = json!(clean(alias, 200));
            }
            let password = probe.dialog.ask(ask).await?.pop().ok_or(INVALID)?;
            probe.current()?;
            return tokio::time::timeout(TIMEOUT, connection.authenticate_password(user, password))
                .await
                .map_err(|_| "timeout")?
                .map_err(|_| "auth_failed")?
                .success()
                .then_some(())
                .ok_or("auth_failed");
        }
        for round in 1..=11 {
            let (title, instructions, prompts) = match response {
                KeyboardInteractiveAuthResponse::Success => return Ok(()),
                KeyboardInteractiveAuthResponse::Failure { .. } => return Err("auth_failed"),
                KeyboardInteractiveAuthResponse::InfoRequest {
                    name,
                    instructions,
                    prompts,
                } => (name, instructions, prompts),
            };
            if round > 10 || prompts.len() > 10 {
                return Err("unsupported_op");
            }
            let answers = if prompts.is_empty() {
                Vec::new()
            } else {
                let prompts: Vec<_> = prompts
                    .iter()
                    .map(|p| json!({"text":clean(&p.prompt,1200),"echo":p.echo}))
                    .collect();
                let mut ask = json!({
                    "round":round,"server":clean(&self.result.alias,200),
                    "address":format!("{}@{}:{}",user,self.result.host,self.result.port),
                    "sessionId":null, "title":clean(&title,200),"instructions":clean(&instructions,1200),"prompts":prompts
                });
                if let Some(alias) = jump_for {
                    ask["jumpFor"] = json!(clean(alias, 200));
                }
                probe.dialog.ask(ask).await?
            };
            probe.current()?;
            response = tokio::time::timeout(
                TIMEOUT,
                connection.authenticate_keyboard_interactive_respond(answers),
            )
            .await
            .map_err(|_| "timeout")?
            .map_err(|_| "auth_failed")?;
        }
        Err("auth_failed")
    }
}

struct Check<'a> {
    profile: &'a Path,
    doc: &'a VaultDocument,
    dialog: &'a Dialogue,
    interactive: bool,
    route: Option<&'a ManagedRoute>,
}

impl Check<'_> {
    fn current(&self) -> Result<(), &'static str> {
        if self.dialog.stopped() {
            return Err(CANCELLED);
        }
        if let Some(route) = self.route {
            route.current()?;
        }
        let live = read_vault_document(self.profile).map_err(|_| CONFLICT)?;
        if self.doc.enabled != live.enabled
            || self.doc.servers != live.servers
            || self.doc.credentials != live.credentials
        {
            return Err(CONFLICT);
        }
        Ok(())
    }
}

pub(in crate::desktop::ssh) struct Chain(Vec<Hop>);

impl Chain {
    pub(in crate::desktop::ssh) fn saved(
        profile: &Path,
        doc: &VaultDocument,
        server: &Map<String, Value>,
        cipher: &dyn SecretCipher,
        interactive: bool,
    ) -> Result<Self, &'static str> {
        if !doc.enabled {
            return Err(RESTRICTED);
        }
        let login = match server.get("credentialId").and_then(Value::as_str) {
            Some(id) => Login::saved(profile, doc, id, cipher)?,
            None if interactive => Login::Interactive,
            None => return Err(RESTRICTED),
        };
        Self::new(profile, doc, server, login, cipher)
    }

    fn new(
        profile: &Path,
        doc: &VaultDocument,
        server: &Map<String, Value>,
        login: Login,
        cipher: &dyn SecretCipher,
    ) -> Result<Self, &'static str> {
        let mut hops = vec![Hop::new(server, login)?];
        let mut next = server.get("jumpServerId").and_then(Value::as_str);
        if let Some(jump) = next {
            if !doc.enabled {
                return Err(RESTRICTED);
            }
            vault::validate_jump_chain(
                &doc.servers,
                server.get("id").and_then(Value::as_str),
                jump,
            )?;
        }
        while let Some(id) = next {
            let row = unique(&doc.servers, id)?;
            let login = Login::saved(
                profile,
                doc,
                row["credentialId"].as_str().ok_or(RESTRICTED)?,
                cipher,
            )?;
            let hop = Hop::new(row.as_object().ok_or(INVALID)?, login)?;
            if hop.pin.is_none() {
                return Err(RESTRICTED);
            }
            hops.push(hop);
            next = row["jumpServerId"].as_str();
        }
        hops.reverse();
        Ok(Self(hops))
    }

    async fn connect(&mut self, check: &Check<'_>) -> Result<Vec<Connection>, &'static str> {
        let mut connections = Vec::new();
        let alias = self.0.last().ok_or(INVALID)?.result.alias.clone();
        let last = self.0.len() - 1;
        for (i, hop) in self.0.iter_mut().enumerate() {
            check.current()?;
            let mut current = tokio::time::timeout(TIMEOUT, hop.connect(connections.last()))
                .await
                .map_err(|_| "timeout")?
                .map_err(|e| if i == last { e } else { "jump_failed" })?;
            let jump_for = (i != last).then_some(alias.as_str());
            hop.authenticate(&mut current, check, jump_for)
                .await
                .map_err(|e| {
                    if i == last || matches!(e, CANCELLED | CONFLICT) {
                        e
                    } else {
                        "jump_failed"
                    }
                })?;
            connections.push(current);
        }
        Ok(connections)
    }

    async fn run(&mut self, check: &Check<'_>) -> Result<(), &'static str> {
        let connections = self.connect(check).await?;
        let connection = connections.last().ok_or(FAILED)?;
        let os = tokio::time::timeout(TIMEOUT, read_os(connection))
            .await
            .map_err(|_| "timeout")??;
        let target = &mut self.0.last_mut().ok_or(INVALID)?.result;
        if let Some((family, label)) = os {
            target.remote_os = Some(family);
            target.remote_os_label = label;
        }
        Ok(())
    }

    pub(in crate::desktop::ssh) fn probe(
        mut self,
        profile: &Path,
        doc: &VaultDocument,
        dialog: &Dialogue,
        interactive: bool,
    ) -> Result<SshTestResult, &'static str> {
        let started = Instant::now();
        let check = Check {
            profile,
            doc,
            dialog,
            interactive,
            route: None,
        };
        let result = runtime()?.block_on(async {
            tokio::select! {
                _=dialog.cancelled()=>Err(CANCELLED),
                res=self.run(&check)=>res,
            }
        });
        check.current()?;
        let mut target = self.0.pop().ok_or(INVALID)?.result;
        target.latency_ms = Some(started.elapsed().as_millis() as u64);
        match result {
            Ok(()) => target.status = "verified",
            Err("new_fingerprint") => target.status = "new_fingerprint",
            Err(e @ (CONFLICT | CANCELLED)) => return Err(e),
            Err(code) => {
                target.error_code = Some(code);
                target.status = match code {
                    "host_key_changed" => "mismatch",
                    "timeout" | "unreachable" | "jump_failed" => "unreachable",
                    "auth_failed" | "agent_key_not_found" | "ssh_agent_unavailable" => {
                        "auth_failed"
                    }
                    _ => "error",
                };
            }
        }
        Ok(target)
    }
}

fn selected<'a>(
    profile: &Path,
    doc: &'a VaultDocument,
    id: &str,
    target: &str,
    port: u16,
) -> Result<&'a Map<String, Value>, &'static str> {
    let server = unique(&doc.servers, id)?.as_object().ok_or(INVALID)?;
    let (endpoint, pin) = Hop::inspect(server)?;
    if !doc.enabled
        || pin.is_none()
        || endpoint.port != port
        || format!("{}@{}", endpoint.username, endpoint.host) != target
    {
        return Err(RESTRICTED);
    }
    if let Some(jump) = server.get("jumpServerId").and_then(Value::as_str) {
        vault::validate_jump_chain(&doc.servers, Some(id), jump)?;
    }
    let mut current = server;
    let mut needs_secret = false;
    loop {
        if !vault::is_valid_stored_server(current) {
            return Err(RESTRICTED);
        }
        let meta = unique(
            &doc.credentials,
            current
                .get("credentialId")
                .and_then(Value::as_str)
                .ok_or(RESTRICTED)?,
        )?
        .as_object()
        .filter(|m| vault::is_valid_stored_credential(m))
        .ok_or(RESTRICTED)?;
        needs_secret |= vault::credential_may_store_secret(meta);
        let Some(next) = current.get("jumpServerId").and_then(Value::as_str) else {
            break;
        };
        current = unique(&doc.servers, next)?.as_object().ok_or(INVALID)?;
        if Hop::inspect(current)?.1.is_none() {
            return Err(RESTRICTED);
        }
    }
    if needs_secret {
        let path = profile.join(vault::SECRETS_FILE);
        if !path.try_exists().map_err(|_| RESTRICTED)?
            || vault::check_secrets_metadata(&path, cfg!(windows))? != (true, false)
        {
            return Err(RESTRICTED);
        }
    }
    Ok(server)
}

pub(in crate::desktop::ssh) fn validate_binding(
    profile: &Path,
    id: &str,
    target: &str,
    port: u16,
) -> Result<(), &'static str> {
    let doc = read_vault_document(profile)?;
    selected(profile, &doc, id, target, port).map(|_| ())
}

pub(in crate::desktop::ssh) struct Forward {
    pub(in crate::desktop::ssh) stream: russh::ChannelStream<client::Msg>,
    _connections: Vec<Connection>,
}

// Keep every transport alive until the daemon stream closes. No shell or OS probe is
// executed on a forwarding connection and no interactive prompt can be issued.
pub(in crate::desktop::ssh) async fn direct(route: &ManagedRoute) -> Result<Forward, &'static str> {
    route.current()?;
    let profile = route.profile.as_path();
    let doc = read_vault_document(profile)?;
    let server = selected(
        profile,
        &doc,
        &route.server_id,
        &route.target,
        route.ssh_port,
    )?;
    let mut chain = Chain::saved(
        profile,
        &doc,
        server,
        &crate::desktop::ssh::secrets::SystemCipher,
        false,
    )?;
    let dialog = Dialogue::new(&Value::Null, |_| {});
    let check = Check {
        profile,
        doc: &doc,
        dialog: &dialog,
        interactive: false,
        route: Some(route),
    };
    let connections = chain.connect(&check).await?;
    drop(chain);
    check.current()?;
    let last = connections.last().ok_or(FAILED)?;
    let pipe = tokio::time::timeout(
        TIMEOUT,
        last.channel_open_direct_tcpip("127.0.0.1", u32::from(route.daemon_port), "127.0.0.1", 0),
    )
    .await
    .map_err(|_| "timeout")?
    .map_err(|_| "forwarding")?;
    check.current()?;
    Ok(Forward {
        stream: pipe.into_stream(),
        _connections: connections,
    })
}

async fn read_os(
    connection: &Connection,
) -> Result<Option<(&'static str, Option<String>)>, &'static str> {
    let (code, out) = exec_probe(connection, REMOTE_OS_PROBE_COMMAND).await?;
    if code == 0 {
        return Ok(parse_remote_os_output(&out, ""));
    }
    let (code, out) = exec_probe(connection, WINDOWS_SHELL_PROBE_COMMAND).await?;
    if code == 0 && is_windows_shell_probe_output(&out) {
        return Ok(Some(("windows", Some("Windows".to_owned()))));
    }
    Err(FAILED)
}

async fn exec_probe(
    connection: &Connection,
    command: &'static str,
) -> Result<(u32, String), &'static str> {
    let mut channel = connection
        .channel_open_session()
        .await
        .map_err(|_| FAILED)?;
    channel.exec(true, command).await.map_err(|_| FAILED)?;
    let mut bytes = Vec::new();
    let mut status = None;
    while let Some(msg) = channel.wait().await {
        match msg {
            russh::ChannelMsg::Data { data } => {
                if bytes.len() + data.len() > PROBE_MAX_OUTPUT_BYTES {
                    return Err(FAILED);
                }
                bytes.extend_from_slice(&data);
            }
            russh::ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
            russh::ChannelMsg::Failure => return Err(FAILED),
            _ => {}
        }
    }
    Ok((
        status.ok_or(FAILED)?,
        String::from_utf8(bytes).map_err(|_| FAILED)?,
    ))
}

pub(in crate::desktop::ssh) fn auxiliary(
    profile: &Path,
    body: &Map<String, Value>,
    dialog: &Dialogue,
    cipher: &dyn SecretCipher,
) -> Result<Value, &'static str> {
    if body.get("action").and_then(Value::as_str) == Some("listAgentKeys") {
        return auth::list(body);
    }
    guard("probeDraft", body)?;
    let doc = read_vault_document(profile)?;
    let login = Login::draft(profile, &doc, &body["login"], cipher)?;
    let host = body["host"].as_str().ok_or(INVALID)?.trim();
    let server = json!({"id":"draft","host":host,"alias":host,"username":body["username"].as_str().ok_or(INVALID)?.trim(),
        "port":body.get("port").cloned().unwrap_or(json!(22)),"hostKey":body.get("trustedKey"),"jumpServerId":body.get("jumpServerId")});
    let chain = Chain::new(
        profile,
        &doc,
        server.as_object().ok_or(INVALID)?,
        login,
        cipher,
    )?;
    let result = chain.probe(
        profile,
        &doc,
        dialog,
        body.get("signIn") == Some(&Value::Bool(true)),
    )?;
    let mut data = project_test_result(&result);
    data.as_object_mut().ok_or(FAILED)?.retain(|k, v| {
        matches!(
            k.as_str(),
            "status" | "algorithm" | "fingerprint" | "expectedFingerprint" | "errorCode" | "error"
        ) && !v.is_null()
    });
    Ok(data)
}
