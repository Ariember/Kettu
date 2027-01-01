//! Official HTTPS transport honoring configured proxy settings and strict endpoint checks.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{
    blocking::{Client, RequestBuilder, Response},
    header::HeaderMap,
};
use std::{io::Read, sync::Arc};

const CLOUD: &str = "https://www.kettu.sh/api/v1";
const SYNC: &str = "https://www.kettu.sh/api/v1/sync";
const MAX_RESPONSE: u64 = 4 * 1024 * 1024;

pub(super) struct Connection<'a> {
    client: &'a Client,
    profile: &'a Path,
    raw: &'a Value,
    account: &'a str,
    access: Arc<oauth::Access>,
}

pub(super) fn client(raw: &Value) -> ResultOf<(Client, String)> {
    oauth::build_https_client(raw).map_err(|err| match err {
        "operation_restricted" => "account",
        _ => "network",
    })
}

fn read(response: Response) -> ResultOf<Vec<u8>> {
    let mut bytes = Vec::new();
    response
        .take(MAX_RESPONSE + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "network")?;
    if bytes.len() as u64 > MAX_RESPONSE {
        return Err("sync");
    }
    Ok(bytes)
}

fn json_body(response: Response) -> ResultOf<Value> {
    serde_json::from_slice(&read(response)?).map_err(|_| "sync")
}

fn header(headers: &HeaderMap, name: &str) -> Option<u64> {
    headers.get(name)?.to_str().ok()?.parse().ok()
}

fn metadata(body: &Value, headers: &HeaderMap, generation: u64) -> ResultOf<Version> {
    let etag = body["etag"]
        .as_str()
        .or_else(|| headers.get("etag")?.to_str().ok())
        .filter(|s| valid_etag(s))
        .ok_or("sync")?;
    let revision = json_safe_u64(&body["revision"])
        .or_else(|| header(headers, "x-sync-revision"))
        .filter(|n| *n > 0 && *n <= store::MAX_SAFE_INTEGER)
        .ok_or("sync")?;
    let vault = json_safe_u64(&body["vaultGeneration"])
        .or_else(|| header(headers, "x-sync-vault-generation"));
    if vault.is_some_and(|n| n != generation) {
        return Err("generation");
    }
    Ok(Version {
        etag: etag.to_owned(),
        revision,
    })
}

impl<'a> Connection<'a> {
    pub(super) fn new(
        client: &'a Client,
        profile: &'a Path,
        raw: &'a Value,
        account: &'a str,
    ) -> ResultOf<Self> {
        let access = oauth::access(profile, raw, None).map_err(auth_error)?;
        Ok(Self {
            client,
            profile,
            raw,
            account,
            access,
        })
    }

    fn send(&mut self, build: impl Fn() -> RequestBuilder) -> ResultOf<Response> {
        for attempt in 0..2 {
            if !self.access.matches_account(self.account)
                || !same_account(self.profile, self.account)
            {
                return Err("account");
            }
            let response = build()
                .bearer_auth(self.access.token.as_str().map_err(|_| "account")?)
                .send()
                .map_err(|_| "network")?;
            match response.status().as_u16() {
                200..=299 => return Ok(response),
                401 if attempt == 0 => {
                    self.access = oauth::access(self.profile, self.raw, Some(&self.access))
                        .map_err(auth_error)?;
                }
                401 | 403 => return Err("account"),
                409 => return Err("generation"),
                412 => return Err("conflict"),
                429 | 500..=599 => return Err("network"),
                _ => return Err("sync"),
            }
        }
        Err("account")
    }

    pub(super) fn refresh(&mut self) -> ResultOf<()> {
        let client = self.client;
        let me = json_body(self.send(|| client.get(format!("{CLOUD}/me")))?)?;
        oauth::save_me(self.profile, &self.access, &me).map_err(|_| "storage")
    }
}

fn auth_error(reason: &'static str) -> &'static str {
    match reason {
        "operation_restricted" => "account",
        "conflict" => "conflict",
        _ => "network",
    }
}

impl Backend for Connection<'_> {
    fn status(&mut self) -> ResultOf<Value> {
        let client = self.client;
        json_body(self.send(|| client.get(format!("{SYNC}/status")))?)
    }

    fn list(&mut self, since: u64) -> ResultOf<Value> {
        let client = self.client;
        json_body(self.send(|| client.get(format!("{SYNC}/items?since={since}&includeDeleted=1")))?)
    }

    fn get(
        &mut self,
        domain: &str,
        group: &str,
        generation: u64,
        version: &Version,
    ) -> ResultOf<Vec<u8>> {
        validate_target(domain, group)?;
        let client = self.client;
        let response = self.send(|| client.get(format!("{SYNC}/items/{domain}/{group}")))?;
        let headers = response.headers().clone();
        let body = read(response)?;
        let (meta, ciphertext) = if headers
            .get("content-type")
            .and_then(|h| h.to_str().ok())
            .is_some_and(|s| s.to_ascii_lowercase().starts_with("application/json"))
        {
            let meta: Value = serde_json::from_slice(&body).map_err(|_| "sync")?;
            let bytes = STANDARD
                .decode(meta["ciphertext"].as_str().ok_or("sync")?)
                .map_err(|_| "sync")?;
            (meta, bytes)
        } else {
            (Value::Null, body)
        };
        if metadata(&meta, &headers, generation)? != *version {
            return Err("conflict");
        }
        if json_safe_u64(&meta["schemaVersion"])
            .or_else(|| header(&headers, "x-sync-schema-version"))
            .is_some_and(|v| v != 1)
        {
            return Err("sync");
        }
        Ok(ciphertext)
    }

    fn put(
        &mut self,
        domain: &str,
        group: &str,
        generation: u64,
        device: &str,
        etag: Option<&str>,
        bytes: Vec<u8>,
    ) -> ResultOf<Version> {
        validate_target(domain, group)?;
        let (header, expected) = match etag {
            Some(tag) if valid_etag(tag) => ("If-Match", tag),
            Some(_) => return Err("sync"),
            None => ("If-None-Match", "*"),
        };
        let client = self.client;
        let response = self.send(|| {
            client
                .put(format!("{SYNC}/items/{domain}/{group}"))
                .header("Content-Type", "application/octet-stream")
                .header("X-Sync-Schema-Version", "1")
                .header("X-Sync-Vault-Generation", generation.to_string())
                .header("X-Sync-Device-Id", device)
                .header(header, expected)
                .body(bytes.clone())
        })?;
        let headers = response.headers().clone();
        let bytes = read(response)?;
        let meta = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).map_err(|_| "sync")?
        };
        metadata(&meta, &headers, generation)
    }

    fn reset(&mut self) -> ResultOf<(u64, u64)> {
        let client = self.client;
        let body = json_body(self.send(|| client.post(format!("{SYNC}/reset")))?)?;
        if body["proRequired"] == true {
            return Err("permissions");
        }
        let vault_generation = json_safe_u64(&body["vaultGeneration"])
            .filter(|n| *n > 0)
            .ok_or("sync")?;
        let used_bytes = json_safe_u64(&body["usedBytes"]).unwrap_or(0);
        Ok((vault_generation, used_bytes))
    }
}
