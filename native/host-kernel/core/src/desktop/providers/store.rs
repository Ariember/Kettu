use super::*;
use crate::desktop::account::{CredentialCipher, SystemCredentialCipher};
use base64::{Engine as _, engine::general_purpose::STANDARD};

const PROVIDERS: &[&str] = &["state", "providers.json"];
const BINDINGS: &[&str] = &["state", "agent-providers.json"];
const KEYS: &[&str] = &["market-keys.json"];

fn read(profile: &Path, parts: &[&str]) -> ResultOf<Option<Value>> {
    storage::read_safe_json(profile, parts, storage::MAX_JSON_BYTES).map_err(|_| FAILED)
}

fn write(profile: &Path, parts: &[&str], value: &Value) -> ResultOf<()> {
    storage::write_compact_json_atomic(profile, parts, value).map_err(|_| FAILED)
}

pub(super) struct Library {
    pub records: Value,
    pub assignments: Value,
    pub keys: Value,
    before: [Option<Value>; 3],
    dirty_keys: bool,
}

impl Library {
    pub fn load(path: &Path) -> ResultOf<Self> {
        let before = [
            read(path, PROVIDERS)?,
            read(path, BINDINGS)?,
            read(path, KEYS)?,
        ];
        let records = before[0]
            .clone()
            .unwrap_or_else(|| json!({"version":1,"providers":[]}));
        let assignments = before[1]
            .clone()
            .unwrap_or_else(|| json!({"version":1,"agents":{},"legacyMigrated":true}));
        if records["version"] != 1 || records["partial"] == true || assignments["version"] != 1 {
            return Err(FAILED);
        }
        let list = records["providers"]
            .as_array()
            .filter(|rows| rows.len() <= 128)
            .ok_or(FAILED)?;
        let mut seen = HashSet::new();
        for p in list {
            if !seen.insert(provider_id(&p["id"]).map_err(|_| FAILED)?)
                || !p["models"].is_array()
                || !p["endpoints"].is_object()
            {
                return Err(FAILED);
            }
        }
        for cfg in assignments["agents"].as_object().ok_or(FAILED)?.values() {
            if cfg["bindings"]
                .as_array()
                .is_none_or(|items| items.iter().any(|b| provider_id(&b["providerId"]).is_err()))
                || cfg.get("officialDisabled").is_some_and(|v| !v.is_boolean())
            {
                return Err(FAILED);
            }
        }
        let keys = match &before[2] {
            None => {
                json!({"values":{},"oauth":{},"agentEnv":{},"providerKeys":{},"providerKeyAddresses":{}})
            }
            Some(root) => {
                let version = root["version"]
                    .as_u64()
                    .filter(|n| (1..=3).contains(n))
                    .ok_or(FAILED)?;
                let stored = &root[if version == 1 { "values" } else { "contents" }];
                let mut decoded = if root["encrypted"].as_bool().ok_or(FAILED)? {
                    let enc = STANDARD
                        .decode(stored.as_str().ok_or(FAILED)?)
                        .map_err(|_| FAILED)?;
                    let mut plain = SystemCredentialCipher.decrypt(&enc)?;
                    let result = serde_json::from_slice::<Value>(&plain);
                    plain.fill(0);
                    result.map_err(|_| FAILED)?
                } else {
                    stored.clone()
                };
                if !decoded.is_object() {
                    return Err(FAILED);
                }
                if version == 1 {
                    decoded = json!({"values":decoded,"oauth":{}});
                }
                if version < 3 {
                    decoded["agentEnv"] = json!({});
                }
                decoded
            }
        };
        if ["values", "oauth", "agentEnv"]
            .iter()
            .any(|k| !keys[*k].is_object())
            || ["providerKeys", "providerKeyAddresses"]
                .iter()
                .any(|k| keys.get(*k).is_some_and(|v| !v.is_object()))
        {
            return Err(FAILED);
        }
        if let Some(values) = keys["providerKeys"].as_object()
            && (values.len() > 128
                || values.iter().any(|(id, k)| {
                    provider_id(&json!(id)).is_err()
                        || k.as_str().is_none_or(|s| {
                            s.is_empty() || s.len() > 8192 || s.chars().any(char::is_control)
                        })
                }))
        {
            return Err(FAILED);
        }
        Ok(Self {
            records,
            assignments,
            keys,
            before,
            dirty_keys: false,
        })
    }

    pub fn providers(&self) -> &[Value] {
        self.records["providers"]
            .as_array()
            .expect("validated provider list")
    }

    pub fn find(&self, id: &str) -> ResultOf<&Value> {
        self.providers()
            .iter()
            .find(|p| p["id"] == id)
            .ok_or(MISSING)
    }

    pub fn replace(&mut self, p: Value) -> ResultOf<()> {
        let id = provider_id(&p["id"])?;
        let i = self
            .providers()
            .iter()
            .position(|row| row["id"] == id)
            .ok_or(MISSING)?;
        self.records["providers"][i] = p;
        Ok(())
    }

    pub fn key(&self, id: &str) -> Option<&str> {
        self.keys["providerKeys"][id]
            .as_str()
            .filter(|v| !v.is_empty())
    }

    pub fn set_key(&mut self, p: &Value, key: Option<&str>) -> ResultOf<()> {
        let id = provider_id(&p["id"])?;
        if let Some(key) = key {
            let key = key.trim();
            if key.is_empty() || key.len() > 8192 || key.chars().any(char::is_control) {
                return Err(INVALID);
            }
            if self.key(id).is_none()
                && self.keys["providerKeys"]
                    .as_object()
                    .is_some_and(|v| v.len() >= 128)
            {
                return Err(RESTRICTED);
            }
            self.keys["providerKeys"][id] = json!(key);
            self.keys["providerKeyAddresses"][id] = json!(addresses(&p["endpoints"])?);
        } else {
            if self.key(id).is_none() {
                return Ok(());
            }
            for field in ["providerKeys", "providerKeyAddresses"] {
                if let Some(obj) = self.keys[field].as_object_mut() {
                    obj.remove(id);
                }
            }
        }
        self.dirty_keys = true;
        Ok(())
    }

    pub fn save(&mut self, profile: &Path) -> ResultOf<()> {
        let sealed = if self.dirty_keys {
            if !SystemCredentialCipher.available() {
                return Err(RESTRICTED);
            }
            let mut plain = serde_json::to_vec(&self.keys).map_err(|_| FAILED)?;
            let enc = SystemCredentialCipher.encrypt(&plain);
            plain.fill(0);
            Some(json!({"version":3,"encrypted":true,"contents":STANDARD.encode(enc?)}))
        } else {
            None
        };
        let parts = [PROVIDERS, BINDINGS, KEYS];
        let after = [
            Some(&self.records),
            Some(&self.assignments),
            sealed.as_ref(),
        ];
        let mut pending = Vec::new();
        for (i, new) in after.iter().enumerate() {
            if let Some(value) = new
                && Some(*value) != self.before[i].as_ref()
            {
                if self.before[i].is_none()
                    && ((i == 0 && self.providers().is_empty())
                        || (i == 1 && self.assignments["agents"] == json!({})))
                {
                    continue;
                }
                if serde_json::to_vec(value).map_err(|_| FAILED)?.len() as u64
                    > storage::MAX_JSON_BYTES
                {
                    return Err(RESTRICTED);
                }
                pending.push((i, *value));
            }
        }
        if pending.is_empty() {
            return Ok(());
        }
        for (part, was) in parts.into_iter().zip(&self.before) {
            if read(profile, part)? != *was {
                return Err(CONFLICT);
            }
        }
        // The broker holds the profile lock. Publish the sealed key last. A crash
        // after an address change leaves the prior credential held, never forwarded.
        for (n, &(i, value)) in pending.iter().enumerate() {
            if let Err(reason) = write(profile, parts[i], value) {
                for &(j, _) in pending[..n].iter().rev() {
                    if let Some(old) = &self.before[j] {
                        write(profile, parts[j], old)?;
                    } else if let Some(file) =
                        storage::resolve_safe_path(profile, parts[j], false).map_err(|_| FAILED)?
                    {
                        std::fs::remove_file(file).map_err(|_| FAILED)?;
                    }
                }
                return Err(reason);
            }
        }
        Ok(())
    }

    pub fn current(&self, profile: &Path) -> ResultOf<bool> {
        for (part, was) in [PROVIDERS, BINDINGS, KEYS].into_iter().zip(&self.before) {
            if read(profile, part)? != *was {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
