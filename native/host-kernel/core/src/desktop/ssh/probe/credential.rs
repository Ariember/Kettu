//! Non-interactive probes of explicitly selected vault servers. An OpenSSH
//! alias in remote/hosts.json must never acquire a vault credential by name.
use super::super::{
    keys,
    vault::{self, INVALID_REQUEST, OPERATION_RESTRICTED, REQUEST_FAILED, VaultDocument},
};
use super::*;

const NOT_FOUND: &str = "not_found";

pub(crate) struct Login {
    credential: Value,
    identity_file: Option<(String, keys::DerivedKeyInfo)>,
    public_key: Option<String>,
}

fn unique<'a>(items: &'a [Value], id: &str) -> Result<&'a Value, &'static str> {
    if id.trim().is_empty() {
        return Err(INVALID_REQUEST);
    }
    let mut matches = items.iter().filter(|row| row["id"] == id);
    let item = matches.next().ok_or(NOT_FOUND)?;
    if matches.next().is_some() || item.as_object().is_none_or(is_deleted) {
        return Err(CONFLICT);
    }
    Ok(item)
}

impl Login {
    pub(crate) fn resolve(
        profile: &Path,
        doc: &VaultDocument,
        server: &Map<String, Value>,
        home: Option<&Path>,
        windows: bool,
    ) -> Result<Self, &'static str> {
        let base = SshTestResult::base(server, None)?;
        if unique(&doc.servers, &base.server_id)?.as_object() != Some(server) {
            return Err(CONFLICT);
        }
        if !doc.enabled
            || !is_valid_ssh_host(&base.host)
            || base.host.contains('%')
            || !is_valid_ssh_username(&base.username)
            || json_i64_opt(server.get("port")) != Some(i64::from(base.port))
            || server.get("signIn").is_some_and(|v| v != "credential")
            || ["jumpServerId", "proxyJump", "syncCredentialIssue"]
                .iter()
                .any(|key| server.get(*key).is_some_and(|v| !v.is_null()))
            || profile
                .to_str()
                .is_none_or(|s| s.contains(['%', '$', '"', '#']) || s.chars().any(char::is_control))
        {
            return Err(OPERATION_RESTRICTED);
        }

        if let Some(key) = server.get("hostKey").filter(|v| !v.is_null()) {
            let algorithm = key["algorithm"].as_str().ok_or(INVALID_REQUEST)?;
            if !vault::is_valid_host_key_digest(
                algorithm,
                key["fingerprint"].as_str().ok_or(INVALID_REQUEST)?,
            ) || !matches!(
                algorithm,
                "ssh-ed25519"
                    | "ssh-rsa"
                    | "ecdsa-sha2-nistp256"
                    | "ecdsa-sha2-nistp384"
                    | "ecdsa-sha2-nistp521"
            ) || (!key["trustSource"].is_null() && key["trustSource"] != "vault")
            {
                return Err(OPERATION_RESTRICTED);
            }
        }
        let credential = unique(
            &doc.credentials,
            server
                .get("credentialId")
                .and_then(Value::as_str)
                .ok_or(OPERATION_RESTRICTED)?,
        )?;
        let obj = credential.as_object().ok_or(INVALID_REQUEST)?;
        if !vault::is_valid_stored_credential(obj) {
            return Err(INVALID_REQUEST);
        }
        if vault::credential_may_store_secret(obj) {
            return Err(OPERATION_RESTRICTED);
        }
        let mut login = Self {
            credential: credential.clone(),
            identity_file: None,
            public_key: None,
        };
        match credential["authType"].as_str() {
            Some("key_file") => {
                let file = credential["keyFilePath"].as_str().ok_or(INVALID_REQUEST)?;
                let selected = keys::selected_key_path(file, home, windows)?;
                if selected.contains(['%', '$'])
                    || keys::inspect_selected_key_file(file, home, windows)?.encrypted
                {
                    return Err(OPERATION_RESTRICTED);
                }
                let identity = keys::derive_openssh_key_file_public_info(Path::new(&selected))
                    .ok_or(INVALID_REQUEST)?;
                if (!credential["keyFingerprint"].is_null()
                    && credential["keyFingerprint"] != identity.fingerprint)
                    || (!credential["keyAlgorithm"].is_null()
                        && credential["keyAlgorithm"] != identity.algorithm)
                {
                    return Err(CONFLICT);
                }
                login.identity_file = Some((selected, identity));
            }
            Some("ssh_agent")
                if matches!(credential["agentProvider"].as_str(), None | Some("system"))
                    && credential["agentSocketPath"].is_null() =>
            {
                if let Some(filter) = credential["agentPublicKey"].as_str() {
                    let parsed = keys::parse_ssh_public_key_filter(filter)?;
                    if parsed.algorithm.is_none() {
                        return Err(INVALID_REQUEST);
                    }
                    if (!credential["keyFingerprint"].is_null()
                        && credential["keyFingerprint"] != parsed.fingerprint)
                        || (!credential["keyAlgorithm"].is_null()
                            && credential["keyAlgorithm"].as_str() != parsed.algorithm.as_deref())
                    {
                        return Err(CONFLICT);
                    }
                    login.public_key = Some(
                        parsed
                            .normalized
                            .split_whitespace()
                            .take(2)
                            .collect::<Vec<_>>()
                            .join(" "),
                    );
                } else if !credential["keyFingerprint"].is_null()
                    || !credential["keyAlgorithm"].is_null()
                {
                    return Err(CONFLICT);
                }
            }
            _ => return Err(OPERATION_RESTRICTED),
        }
        Ok(login)
    }

    fn current(
        &self,
        profile: &Path,
        server: &Map<String, Value>,
        id: &str,
    ) -> Result<(), &'static str> {
        let doc = read_vault_document(profile).map_err(|_| CONFLICT)?;
        let cred_id = self.credential["id"].as_str().ok_or(CONFLICT)?;
        if !doc.enabled
            || unique(&doc.servers, id).ok().and_then(Value::as_object) != Some(server)
            || unique(&doc.credentials, cred_id).ok() != Some(&self.credential)
            || self.identity_file.as_ref().is_some_and(|(file, identity)| {
                keys::derive_openssh_key_file_public_info(Path::new(file)).as_ref()
                    != Some(identity)
            })
        {
            return Err(CONFLICT);
        }
        Ok(())
    }

    pub(crate) fn probe(
        &self,
        profile: &Path,
        server: &Map<String, Value>,
        runner: &dyn CommandRunner,
    ) -> Result<SshTestResult, &'static str> {
        let mut base = SshTestResult::base(server, None)?;
        self.current(profile, server, &base.server_id)?;
        if is_git_only_ssh_host(&base.host, &base.username) {
            base.status = "git_only";
            return Ok(base);
        }
        let started = Instant::now();
        let dir = profile.join("ssh-rt");
        create_private_dir(&dir)?;
        let temp = || {
            tempfile::NamedTempFile::new_in(&dir)
                .map(|t| t.into_temp_path())
                .map_err(|_| REQUEST_FAILED)
        };
        let hosts = temp()?;
        let mut common = vec!["-F".to_owned(), "none".to_owned()];
        common.extend(SSH_BASE_OPTIONS.iter().map(|s| s.to_string()));
        common.extend(
            [
                "-n",
                "-o",
                "ControlMaster=no",
                "-o",
                "ControlPath=none",
                "-o",
                "GlobalKnownHostsFile=none",
                "-o",
                "UpdateHostKeys=no",
                "-o",
                "CheckHostIP=no",
                "-o",
                "HashKnownHosts=no",
                "-o",
                "NumberOfPasswordPrompts=0",
                "-o",
            ]
            .map(str::to_owned),
        );
        common.push(format!(
            "UserKnownHostsFile={}",
            format_user_known_hosts_option(&[hosts.to_path_buf()])
        ));
        let pin = server.get("hostKey").filter(|v| !v.is_null());
        if let Some(algorithm) = pin.and_then(|k| k["algorithm"].as_str()) {
            let algorithm = if algorithm == "ssh-rsa" {
                "rsa-sha2-512,rsa-sha2-256"
            } else {
                algorithm
            };
            common.extend(["-o".into(), format!("HostKeyAlgorithms={algorithm}")]);
        }
        let invoke = |mut args: Vec<String>, command: &str| {
            args.extend([
                "-l".into(),
                base.username.clone(),
                "-p".into(),
                base.port.to_string(),
                "--".into(),
                base.host.clone(),
                command.into(),
            ]);
            runner.run_buffered(
                "ssh",
                &args,
                PROBE_TIMEOUT_MS,
                PROBE_MAX_OUTPUT_BYTES,
                PROBE_MAX_OUTPUT_BYTES,
            )
        };
        // The discovery connection has no credential or agent. Only this
        // ephemeral file can receive the offered public key.
        let mut discovery = common.clone();
        discovery.extend(
            [
                "-o",
                "StrictHostKeyChecking=accept-new",
                "-o",
                "PreferredAuthentications=none",
                "-o",
                "IdentityAgent=none",
                "-o",
                "IdentityFile=none",
                "-o",
                "PubkeyAuthentication=no",
            ]
            .map(str::to_owned),
        );
        let scan = invoke(discovery, "true");
        self.current(profile, server, &base.server_id)?;
        if scan.timed_out || scan.truncated || scan.spawn_error_code.is_some() {
            return Ok(failure(base, &scan, false));
        }
        let raw = vault::read_checked_file(&hosts, 64 * 1024)
            .map_err(|_| REQUEST_FAILED)?
            .ok_or(REQUEST_FAILED)?;
        let entries =
            parse_known_hosts_text(std::str::from_utf8(&raw).map_err(|_| REQUEST_FAILED)?, "");
        let pattern = vault::format_known_hosts_host_pattern(&base.host, base.port);
        let [key] = entries.as_slice() else {
            return Ok(failure(base, &scan, false));
        };
        if key.marker.is_some() || !key.host_patterns.eq_ignore_ascii_case(&pattern) {
            return Err("operation_restricted");
        }
        base.algorithm = Some(key.algorithm.clone());
        base.fingerprint = Some(key.fingerprint.clone());
        base.latency_ms = Some(started.elapsed().as_millis() as u64);
        let Some(pin) = pin else {
            base.status = "new_fingerprint";
            return Ok(base);
        };
        if pin["fingerprint"] != key.fingerprint || pin["algorithm"] != key.algorithm {
            base.status = "mismatch";
            base.error_code = Some("host_key_changed");
            base.expected_algorithm = pin["algorithm"].as_str().map(str::to_owned);
            base.expected_fingerprint = pin["fingerprint"].as_str().map(str::to_owned);
            return Ok(base);
        }
        // Rebuild from the single matching key. A host change between the two
        // connections must fail the normal strict OpenSSH host key check.
        let content = format!("{} {} {}\n", pattern, key.algorithm, key.public_key_base64);
        write_file_atomic(&hosts, content.as_bytes()).map_err(|_| REQUEST_FAILED)?;
        common.extend(
            [
                "-o",
                "StrictHostKeyChecking=yes",
                "-o",
                "PreferredAuthentications=publickey",
            ]
            .map(str::to_owned),
        );
        let public_file = if let Some(key) = &self.public_key {
            let file = temp()?;
            fs::write(&file, key).map_err(|_| REQUEST_FAILED)?;
            Some(file)
        } else {
            None
        };
        let identity = if let Some((file, _)) = &self.identity_file {
            common.extend(["-o".into(), "IdentityAgent=none".into()]);
            Some(file.as_str())
        } else {
            public_file
                .as_ref()
                .map(|file| file.to_str().ok_or(REQUEST_FAILED))
                .transpose()?
        };
        if let Some(path) = identity {
            common.extend([
                "-o".into(),
                "IdentitiesOnly=yes".into(),
                "-i".into(),
                path.to_owned(),
            ]);
        } else {
            common.extend(["-o".into(), "IdentityFile=none".into()]);
        }
        self.current(profile, server, &base.server_id)?;
        let mut run = invoke(common.clone(), REMOTE_OS_PROBE_COMMAND);
        if should_run_windows_shell_probe(&run) {
            self.current(profile, server, &base.server_id)?;
            let next = invoke(common, WINDOWS_SHELL_PROBE_COMMAND);
            if is_windows_shell_probe_success(&next) {
                run = next;
            }
        }
        self.current(profile, server, &base.server_id)?;
        base.latency_ms = Some(started.elapsed().as_millis() as u64);
        base.trust_source = Some("vault");
        let stdout = String::from_utf8_lossy(&run.stdout);
        if run.timed_out || run.truncated || run.code.is_none_or(|c| c == 255) {
            return Ok(failure(base, &run, true));
        } else if is_git_only_ssh_banner(&format!("{stdout}\n{}", run.stderr)) {
            base.status = "git_only";
        } else if run.code == Some(0) {
            base.status = "verified";
            if let Some((family, label)) = parse_remote_os_output(&stdout, &run.stderr) {
                base.remote_os = Some(family);
                base.remote_os_label = label;
            }
        } else {
            return Ok(failure(base, &run, true));
        }
        Ok(base)
    }
}

fn failure(mut base: SshTestResult, run: &BufferedCommandResult, auth: bool) -> SshTestResult {
    if run.timed_out {
        base.status = "unreachable";
        base.error_code = Some("timeout");
        base.unreachable_cause = Some("timed out");
        base.error = Some("Connection timed out.".into());
    } else if run.spawn_error_code.as_deref() == Some("ENOENT") {
        base.error_code = Some("ssh_client_missing");
        base.error = Some("OpenSSH client is unavailable.".into());
    } else if auth && ssh_problem(&run.stderr) == Some("auth") {
        base.status = "auth_failed";
        base.auth_reason = Some(classify_auth_failure_reason(&run.stderr));
        base.error_code = Some(classify_ssh_probe_error(
            &run.stderr,
            None,
            Some("auth_failed"),
        ));
        base.error = Some("SSH authentication failed.".into());
    } else {
        base.status = "unreachable";
        base.error_code = Some(classify_ssh_probe_error(
            &run.stderr,
            run.spawn_error_code.as_deref(),
            None,
        ));
        base.error = Some("Could not verify the SSH connection.".into());
    }
    base
}
