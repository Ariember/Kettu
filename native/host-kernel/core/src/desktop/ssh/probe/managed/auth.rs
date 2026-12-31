use super::*;
use crate::desktop::ssh::secrets::{SecretCipher, SshCredentialSecret, SshSecretsStore};
use russh::keys::PrivateKeyWithHashAlg;
use russh::keys::agent::{
    AgentIdentity,
    client::{AgentClient, AgentStream},
};

pub(super) enum Login {
    Password(SshCredentialSecret),
    Key(Arc<russh::keys::PrivateKey>),
    Agent {
        socket: String,
        fingerprint: Option<String>,
    },
    Interactive,
}

fn endpoint(provider: &str, explicit: &str) -> Result<String, &'static str> {
    let socket = vault::normalize_ssh_agent_socket_path(explicit);
    let path = match (provider, socket.is_empty()) {
        ("system", true) => std::env::var("SSH_AUTH_SOCK").unwrap_or_default(),
        ("1password", true) if cfg!(windows) => String::new(),
        ("1password", true) => {
            if cfg!(target_os = "macos") {
                "~/Library/Group Containers/2BUA8C4S2C.com.1password/t/agent.sock".to_owned()
            } else {
                "~/.1password/agent.sock".to_owned()
            }
        }
        ("1password" | "custom", false) => socket,
        _ => return Err(INVALID),
    };
    #[cfg(windows)]
    let path = if path.is_empty() {
        r"\\.\pipe\openssh-ssh-agent".to_owned()
    } else {
        path.replace('/', "\\")
    };
    if !vault::is_ssh_agent_socket_path(&path) {
        return Err(INVALID);
    }
    #[cfg(unix)]
    if let Some(rest) = path.strip_prefix("~/") {
        return keys::user_home_dir()
            .ok_or(FAILED)?
            .join(rest)
            .into_os_string()
            .into_string()
            .map_err(|_| INVALID);
    }
    Ok(path)
}

type Agent = AgentClient<Box<dyn AgentStream + Send + Unpin>>;

async fn agent(socket: &str) -> Result<Agent, &'static str> {
    #[cfg(windows)]
    let stream = AgentClient::connect_named_pipe(socket).await;
    #[cfg(unix)]
    let stream = AgentClient::connect_uds(socket).await;
    stream
        .map(AgentClient::dynamic)
        .map_err(|_| "ssh_agent_unavailable")
}

pub(super) fn list(body: &Map<String, Value>) -> Result<Value, &'static str> {
    guard("listAgentKeys", body)?;
    let socket = endpoint(
        body.get("agentProvider")
            .and_then(Value::as_str)
            .unwrap_or("system"),
        body.get("agentSocketPath")
            .and_then(Value::as_str)
            .unwrap_or(""),
    )?;
    runtime()?.block_on(async {
        let keys = tokio::time::timeout(Duration::from_secs(5),async {
            agent(&socket).await?.request_identities().await.map_err(|_|FAILED)
        }).await;
        let Ok(Ok(keys))=keys else {
            return Ok(json!({"state":"unavailable","reason":"Could not read the selected SSH agent."}));
        };
        let keys:Vec<_>=keys.into_iter().filter_map(|k|{
            let AgentIdentity::PublicKey{key,comment}=k else{return None};
            Some(json!({"algorithm":key.algorithm().as_str(),"fingerprint":fingerprint(&key),"comment":clean(&comment,256)}))
        }).collect();
        Ok(json!({"state":"ok","keys":keys}))
    })
}

impl Login {
    pub(super) fn saved(
        profile: &Path,
        doc: &VaultDocument,
        id: &str,
        cipher: &dyn SecretCipher,
    ) -> Result<Self, &'static str> {
        let row = unique(&doc.credentials, id)?;
        let meta = row
            .as_object()
            .filter(|m| vault::is_valid_stored_credential(m))
            .ok_or(INVALID)?;
        let mut secret = if vault::credential_may_store_secret(meta) {
            let store = SshSecretsStore::load(profile, cipher)?;
            if store.is_plain_text() || !store.can_encrypt() {
                return Err(RESTRICTED);
            }
            store.get(id).cloned().ok_or(RESTRICTED)?
        } else {
            SshCredentialSecret::default()
        };
        match row["authType"].as_str() {
            Some("managed_password")
                if secret
                    .password
                    .as_deref()
                    .is_some_and(|p| !p.is_empty() && !p.contains(['\0', '\n', '\r'])) =>
            {
                Ok(Self::Password(secret))
            }
            Some("managed_key" | "key_file") => {
                if row["authType"] == "key_file" {
                    secret.private_key = Some(keys::import_managed_key_file(
                        row["keyFilePath"].as_str().ok_or(INVALID)?,
                        keys::user_home_dir().as_deref(),
                        cfg!(windows),
                    )?);
                }
                let login = Self::private(&secret)?;
                let Self::Key(ref key) = login else {
                    return Err(INVALID);
                };
                let public = key.public_key();
                if (!row["keyFingerprint"].is_null()
                    && row["keyFingerprint"] != fingerprint(public))
                    || (!row["keyAlgorithm"].is_null()
                        && row["keyAlgorithm"] != public.algorithm().as_str())
                {
                    return Err(CONFLICT);
                }
                Ok(login)
            }
            Some("ssh_agent") => {
                let socket = endpoint(
                    row["agentProvider"].as_str().unwrap_or("system"),
                    row["agentSocketPath"].as_str().unwrap_or(""),
                )?;
                let filter = row["agentPublicKey"]
                    .as_str()
                    .map(keys::parse_ssh_public_key_filter)
                    .transpose()?;
                if !row["keyFingerprint"].is_null()
                    && filter
                        .as_ref()
                        .is_none_or(|f| row["keyFingerprint"] != f.fingerprint)
                {
                    return Err(CONFLICT);
                }
                Ok(Self::Agent {
                    socket,
                    fingerprint: filter.map(|f| f.fingerprint),
                })
            }
            _ => Err(INVALID),
        }
    }

    fn private(secret: &SshCredentialSecret) -> Result<Self, &'static str> {
        let key = secret.private_key.as_deref().ok_or(INVALID)?.trim();
        if !key.starts_with("-----BEGIN ") || key.len() as u64 > keys::SSH_KEY_FILE_MAX_BYTES {
            return Err(INVALID);
        }
        let key = russh::keys::decode_secret_key(key, secret.passphrase.as_deref())
            .map_err(|_| "invalid_key")?;
        if key.is_encrypted() {
            return Err("invalid_key");
        }
        Ok(Self::Key(Arc::new(key)))
    }

    pub(super) fn draft(
        profile: &Path,
        doc: &VaultDocument,
        login: &Value,
        cipher: &dyn SecretCipher,
    ) -> Result<Self, &'static str> {
        let fields = login.as_object().ok_or(INVALID)?;
        if login["kind"] == "saved" {
            if fields.len() != 2 {
                return Err(INVALID);
            }
            return Self::saved(
                profile,
                doc,
                login["credentialId"].as_str().ok_or(INVALID)?,
                cipher,
            );
        }
        if login["kind"] != "typed"
            || [
                "action",
                "id",
                "name",
                "confirmed",
                "expectedRevision",
                "clearPassphrase",
            ]
            .iter()
            .any(|k| fields.contains_key(*k))
        {
            return Err(INVALID);
        }
        let mut fields = fields.clone();
        fields.remove("kind");
        fields.insert("name".to_owned(), json!(vault::generate_uuid_v4()?));
        let mut checked = keys::validate_credential_input(
            &fields,
            None,
            None,
            true,
            keys::user_home_dir().as_deref(),
            cfg!(windows),
        )?;
        let mut secret = SshCredentialSecret {
            private_key: checked.private_key.take(),
            passphrase: checked.passphrase.take(),
            password: checked.password.take(),
        };
        match checked.auth_type.as_str() {
            "managed_password" => Ok(Self::Password(secret)),
            "key_file" | "managed_key" => {
                if let Some(path) = checked.key_file_path.as_deref() {
                    secret.private_key = Some(keys::import_managed_key_file(
                        path,
                        keys::user_home_dir().as_deref(),
                        cfg!(windows),
                    )?);
                }
                Self::private(&secret)
            }
            "ssh_agent" => Ok(Self::Agent {
                socket: endpoint(
                    checked.agent_provider.as_deref().unwrap_or("system"),
                    checked.agent_socket_path.as_deref().unwrap_or(""),
                )?,
                fingerprint: checked.key_fingerprint.take(),
            }),
            _ => Err(INVALID),
        }
    }

    pub(super) async fn try_login(
        &self,
        connection: &mut Connection,
        user: &str,
    ) -> Result<bool, &'static str> {
        let auth = match self {
            Self::Password(s) => {
                connection
                    .authenticate_password(user, s.password.as_deref().ok_or(INVALID)?)
                    .await
            }
            Self::Key(key) => {
                let hash = connection
                    .best_supported_rsa_hash()
                    .await
                    .map_err(|_| FAILED)?
                    .flatten();
                connection
                    .authenticate_publickey(user, PrivateKeyWithHashAlg::new(key.clone(), hash))
                    .await
            }
            Self::Agent {
                socket,
                fingerprint: filter,
            } => {
                let mut signer = agent(socket).await?;
                let keys = signer
                    .request_identities()
                    .await
                    .map_err(|_| "ssh_agent_unavailable")?;
                let mut attempted = false;
                let hash = connection
                    .best_supported_rsa_hash()
                    .await
                    .map_err(|_| FAILED)?
                    .flatten();
                for entry in keys {
                    let AgentIdentity::PublicKey { key, .. } = entry else {
                        continue;
                    };
                    if filter.as_ref().is_some_and(|f| f != &fingerprint(&key)) {
                        continue;
                    }
                    attempted = true;
                    let result = connection
                        .authenticate_publickey_with(user, key, hash, &mut signer)
                        .await
                        .map_err(|_| "auth_failed")?;
                    match result {
                        russh::client::AuthResult::Success => return Ok(true),
                        russh::client::AuthResult::Failure {
                            partial_success: true,
                            ..
                        } => break,
                        _ => {}
                    }
                }
                if !attempted {
                    return Err("agent_key_not_found");
                }
                return Ok(false);
            }
            Self::Interactive => return Ok(false),
        };
        auth.map(|a| a.success()).map_err(|_| "auth_failed")
    }
}
