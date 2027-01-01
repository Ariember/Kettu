//! Bootstrap an explicitly selected SSH or WSL target on a worker. The broker
//! alone may commit its pin after the authenticated control welcome.
use super::super::{
    channel::{CancelToken, SshDevice},
    hub::SshHostHub,
};
use super::*;
use serde_json::json;

pub struct Pairing {
    identity: HubIdentity,
    row: Value,
}

fn target(profile: &Path, data: &Value) -> Result<(ChannelTarget, Value), &'static str> {
    let obj = data.as_object().ok_or(INVALID_REQUEST)?;
    let check = |fields: &[&str]| {
        if obj.keys().all(|key| fields.contains(&key.as_str())) {
            Ok(())
        } else {
            Err(INVALID_REQUEST)
        }
    };
    match data["action"].as_str() {
        Some("addSsh") => {
            check(&[
                "action",
                "target",
                "confirmedDeploy",
                "sshPort",
                "identityFile",
            ])?;
            if data["confirmedDeploy"] != true {
                return Err(INVALID_REQUEST);
            }
            let target = data["target"]
                .as_str()
                .and_then(parse_ssh_target)
                .ok_or(INVALID_REQUEST)?;
            let mut ssh = SshTarget::new(target.clone());
            let mut route = json!({"target":target,"startup":"on_launch"});
            if let Some(value) = data.get("sshPort") {
                let port = parse_port(Some(value)).ok_or(INVALID_REQUEST)?;
                route["sshPort"] = json!(port);
                ssh.ssh_port = Some(port);
            }
            if let Some(value) = data.get("identityFile") {
                let path =
                    validate_identity_file(value.as_str().ok_or(INVALID_REQUEST)?, cfg!(windows))?;
                route["identityFile"] = json!(path);
                ssh.identity_file = Some(path.clone());
                ssh.auth = SshAuthMode::AuthorizedKeyFile { path };
            }
            ssh.user_known_hosts_files =
                resolve_known_hosts_files(profile, cfg!(windows), user_home_dir().as_deref())?;
            Ok((
                ChannelTarget::Ssh(ssh),
                json!({"provider":"ssh","ssh":route}),
            ))
        }
        Some("addWsl") => {
            check(&["action", "distro", "startup"])?;
            if !cfg!(windows) {
                return Err(UNSUPPORTED_PLATFORM);
            }
            let distro = data["distro"].as_str().ok_or(INVALID_REQUEST)?;
            if parse_wsl_distro_name(distro).as_deref() != Some(distro) {
                return Err(INVALID_REQUEST);
            }
            let startup = parse_startup_mode(&data["startup"]).ok_or(INVALID_REQUEST)?;
            Ok((
                ChannelTarget::Wsl(WslTarget::new(distro)),
                json!({"provider":"wsl","wsl":{"distro":distro,"startup":startup.as_wire(),"managedRun":true}}),
            ))
        }
        _ => Err(INVALID_REQUEST),
    }
}

fn check_duplicate(rows: &[SavedHostRecord], row: &Value) -> Result<(), &'static str> {
    if rows.len() >= MAX_STORED_HOSTS
        || rows.iter().any(|r| {
            row["id"] == r.id
                || match &r.transport {
                    SavedTransport::Ssh(s) => {
                        row["ssh"]["target"] == s.target
                            && parse_port(row["ssh"].get("sshPort")).unwrap_or(22)
                                == s.ssh_port.unwrap_or(22)
                    }
                    SavedTransport::Wsl(w) => row["wsl"]["distro"]
                        .as_str()
                        .is_some_and(|v| v.eq_ignore_ascii_case(&w.distro)),
                    _ => false,
                }
        })
    {
        return Err("conflict");
    }
    Ok(())
}

pub fn connect(
    profile: &Path,
    data: &Value,
    cancel: &CancelToken,
) -> Result<Pairing, &'static str> {
    let rows = directory_records(profile, cfg!(windows))?;
    let (target, mut row) = target(profile, data)?;
    check_duplicate(&rows, &row)?;
    let identity =
        super::super::identity::load_existing_readonly(profile)?.ok_or("auth_required")?;
    let platform = client_platform(cfg!(windows));
    let name = std::env::var(if cfg!(windows) {
        "COMPUTERNAME"
    } else {
        "HOSTNAME"
    })
    .ok()
    .as_deref()
    .and_then(normalize_device_name)
    .unwrap_or_else(|| "Oinas".to_owned());
    let mut session = SessionConfig::desktop(APP_VERSION, platform, name.clone());
    session.browser_feature = false;
    session.regions_channel = false;
    let device = SshDevice {
        public_key: identity.public_key_base64(),
        name: name.clone(),
        kind: "desktop".into(),
        platform: platform.into(),
        model: "Oinas".into(),
    };
    let mut config =
        SshHostHubConfig::bootstrap(target, identity.clone(), session, Some(device), None);
    config.reconnect.auto_reconnect = false;
    let timeout = config.channel.bootstrap_timeout
        + SSH_HANDSHAKE_TIMEOUT
        + Duration::from_millis(config.session.welcome_timeout_ms);
    let hub = SshHostHub::new(config).map_err(|e| e.code())?;
    let result = hub.connect_with_timeout(timeout, Some(cancel));
    hub.close();
    let snapshot = result.map_err(|e| e.code())?;
    let host = snapshot
        .bootstrap
        .and_then(|b| b.host)
        .ok_or(HOST_START_FAILED)?;
    let welcome = snapshot.welcome.ok_or(HOST_START_FAILED)?;
    if snapshot.host_id.as_deref() != Some(host.host_id.as_str())
        || welcome.device.id != identity.device_id()
    {
        return Err(OPERATION_RESTRICTED);
    }
    let provider = if matches!(
        snapshot.transport,
        super::super::channel::TransportKind::Ssh
    ) {
        "ssh"
    } else {
        "wsl"
    };
    row[provider]["port"] = json!(host.port);
    row["publicKey"] = json!(host.public_key);
    row["id"] = json!(host.host_id);
    row["name"] = json!(welcome.host.name);
    row["platform"] = json!(welcome.host.platform);
    row["version"] = json!(welcome.host.version);
    row["deviceName"] = json!(name);
    row["nativeDaemon"] = json!(true);
    Ok(Pairing { identity, row })
}

impl Pairing {
    pub fn commit(self, profile: &Path) -> Result<(SavedRow, SshHostHubConfig), &'static str> {
        let pinned =
            super::super::identity::load_existing_readonly(profile)?.ok_or("auth_required")?;
        if pinned.device_id() != self.identity.device_id() {
            return Err("conflict");
        }
        append(profile, self.row, pinned)
    }
}

fn append(
    profile: &Path,
    row: Value,
    identity: HubIdentity,
) -> Result<(SavedRow, SshHostHubConfig), &'static str> {
    let path = profile.join("remote/hosts.json");
    let original = read_checked_file(&path, MAX_HOSTS_FILE_BYTES)?;
    check_duplicate(&directory_records(profile, cfg!(windows))?, &row)?;
    let mut doc = match &original {
        Some(bytes) => serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes))
            .map_err(|_| REQUEST_FAILED)?,
        None => json!({"version":1,"hosts":[]}),
    };
    let record = parse_host_entry(row.as_object().ok_or(INVALID_REQUEST)?)?;
    if record.id_mismatch || record.has_unknown_fields || !record.native_daemon {
        return Err(OPERATION_RESTRICTED);
    }
    let config = build_config(
        profile,
        &record,
        identity,
        cfg!(windows),
        user_home_dir().as_deref(),
    )?;
    let saved = SavedRow::from_record(record)?;
    doc["hosts"].as_array_mut().ok_or(REQUEST_FAILED)?.push(row);
    let output = serde_json::to_vec_pretty(&doc).map_err(|_| REQUEST_FAILED)?;
    if output.len() as u64 > MAX_HOSTS_FILE_BYTES
        || read_checked_file(&path, MAX_HOSTS_FILE_BYTES)? != original
    {
        return Err("conflict");
    }
    super::super::vault::write_file_atomic(&path, &output)?;
    Ok((saved, config))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::ssh::channel::ConnectMode;
    #[test]
    fn pairing_requires_confirmation_and_reconnect_never_reregisters_a_device() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        fs::create_dir(profile.join("remote")).unwrap();
        assert!(target(profile, &json!({"action":"addSsh","target":"dev"})).is_err());
        assert!(
            target(
                profile,
                &json!({"action":"addSsh","target":"-W","confirmedDeploy":true})
            )
            .is_err()
        );
        let (_, mut row) = target(
            profile,
            &json!({"action":"addSsh","target":"dev","confirmedDeploy":true}),
        )
        .unwrap();
        let device = HubIdentity::from_private_bytes([1; 32]).unwrap();
        let host = HubIdentity::from_private_bytes([2; 32]).unwrap();
        row["ssh"]["port"] = json!(52488);
        row["nativeDaemon"] = json!(true);
        row["publicKey"] = json!(host.public_key_base64());
        row["id"] = json!(host.device_id());
        let (saved, _) = append(profile, row.clone(), device.clone()).unwrap();
        let config = saved_config(profile, &saved.id, device.clone()).unwrap();
        assert!(
            matches!(config.mode,ConnectMode::Bootstrap{device:None,expected_public_key:Some(ref k)} if k==&host.public_key_base64())
        );
        assert!(matches!(append(profile, row, device), Err("conflict")));
        assert_eq!(directory(profile).unwrap().len(), 1);
    }
}
