//! Explicit live quota refresh for external HTTP providers (`GET /v1/kettu/quotas`) and
//! installed CLIs (`codex app-server`, `agy usage --json`) with scoped vault reads, N-to-1
//! reconciliation, proxy support, and backoff.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard, OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use reqwest::blocking::Client;
use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderMap, HeaderName, HeaderValue};
use reqwest::{NoProxy, Proxy, Url, redirect::Policy};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use super::Refresh;
use crate::desktop::account::vault::{
    CredentialCipher, SecretBytes, SystemCredentialCipher, zero_bytes,
};
use crate::desktop::agents::{
    self, catalog::CODEX_MIN_VERSION, parse_settings as parse_agent_settings,
    registered_agents as registered_agent_map,
};
use crate::desktop::runtime::{Environment, apply_environment};
use crate::desktop::schedules::PlanLimit;

use super::super::prefs::{has_forbidden_chars, is_valid_source_key, read_quota_prefs};
use super::super::profile_meta::{
    ProfileMeta, WirePlanAmount, WirePlanBalance, WirePlanCard, WirePlanLimit,
    default_harness_name, safe_display_label,
};
use super::super::{harness_of, is_real_agent, is_symlink_or_reparse, parse_settings};

const MAX_STATE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_KEYS_BYTES: u64 = 8 * 1024 * 1024;
const MAX_HTTP_BYTES: usize = 128 * 1024;
const MAX_CLI_BYTES: usize = 256 * 1024;
const MAX_RPC_LINE: usize = 2 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(10);
const MIN_REFRESH_SECS: u64 = 60;
const MAX_REFRESH_SECS: u64 = 3_600;
const APP_VER: &str = match option_env!("KETTU_APP_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

fn is_zero(v: &usize) -> bool {
    *v == 0
}
fn s_at<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k)?.as_str()
}
fn f_at(v: &Value, k: &str) -> Option<f64> {
    v.get(k)?.as_f64().filter(|n| n.is_finite())
}
fn b_at(v: &Value, k: &str) -> bool {
    v.get(k).and_then(Value::as_bool) == Some(true)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WirePlanCardOut {
    #[serde(flatten)]
    pub(super) card: WirePlanCard,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) provenance: Vec<Value>,
    #[serde(skip_serializing_if = "is_zero")]
    pub(super) merged_external_count: usize,
}
impl From<WirePlanCard> for WirePlanCardOut {
    fn from(card: WirePlanCard) -> Self {
        Self {
            card,
            provenance: Vec::new(),
            merged_external_count: 0,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireExternalQuotasOut {
    pub(super) groups: Vec<Value>,
    pub(super) hidden_merged_count: usize,
    pub(super) total_merged_count: usize,
    pub(super) updated_at: u64,
}

struct ProviderSecret(SecretBytes);
impl ProviderSecret {
    fn from_string(mut s: String) -> Self {
        let bytes = s.as_bytes().to_vec();
        // SAFETY: All-zero bytes are valid ASCII NUL UTF-8.
        unsafe { zero_bytes(s.as_bytes_mut()) };
        s.clear();
        Self(SecretBytes::new(bytes))
    }
    fn as_str(&self) -> Option<&str> {
        self.0.as_str().ok().filter(|s| !s.is_empty())
    }
}
impl fmt::Debug for ProviderSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ProviderSecret(<redacted>)")
    }
}

struct ScopedSecret {
    key: ProviderSecret,
    addresses: Option<Vec<String>>,
}
impl fmt::Debug for ScopedSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScopedSecret")
            .field("key", &"<redacted>")
            .field("addresses", &self.addresses.as_ref().map(Vec::len))
            .finish()
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExtCard {
    key: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    skip_in_ring: bool,
    id: String,
    source_key: String,
    source_kind: &'static str,
    source_title: String,
    title: String,
    brand: Option<String>,
    tier: Option<String>,
    pooled_count: Option<u32>,
    #[serde(skip)]
    identity_hash: Option<String>,
    limits: Vec<WirePlanLimit>,
    balances: Vec<WirePlanBalance>,
    state: &'static str,
    has_error: bool,
    observed_at: i64,
    active_route: bool,
    provider_id: String,
    provenance: Vec<Value>,
}

#[derive(Clone)]
struct ExtCacheEntry {
    provider_id: String,
    title: String,
    cards: Vec<ExtCard>,
    read_at: Option<i64>,
    failed: bool,
    next_allowed_at: i64,
    failures: u32,
    signature: String,
}

#[derive(Default)]
struct ProfileLiveCache {
    external: HashMap<String, ExtCacheEntry>,
    cli: HashMap<String, (Option<WirePlanCard>, Option<String>)>,
    updated_at: u64,
}

fn lock_caches() -> MutexGuard<'static, HashMap<PathBuf, ProfileLiveCache>> {
    static CACHES: OnceLock<Mutex<HashMap<PathBuf, ProfileLiveCache>>> = OnceLock::new();
    CACHES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
fn cache_key(profile: &Path) -> PathBuf {
    fs::canonicalize(profile).unwrap_or_else(|_| profile.to_path_buf())
}

// ---------------------------------------------------------------------------
// Service entrypoints
// ---------------------------------------------------------------------------

pub(super) fn cached_reconciled_quotas(
    profile: &Path,
    meta: &ProfileMeta,
) -> (Vec<WirePlanCardOut>, WireExternalQuotasOut) {
    let snap = lock_caches()
        .get(&cache_key(profile))
        .map(|c| (c.cli.clone(), c.external.clone(), c.updated_at));
    let Some((cli, ext, updated_at)) = snap else {
        return (
            meta.limits()
                .iter()
                .cloned()
                .map(WirePlanCardOut::from)
                .collect(),
            WireExternalQuotasOut::default(),
        );
    };
    let hashes = read_agents_state(profile)
        .map(|(_, h)| h)
        .unwrap_or_default();
    reconcile_output(meta, &cli, &hashes, &ext, updated_at)
}

pub(super) fn handle_refresh_external_quotas(
    profile: &Path,
    raw: &Value,
    source_key: Option<&str>,
    force: bool,
    now: i64,
) -> Result<Value, &'static str> {
    refresh_external_quotas_with(
        profile,
        raw,
        source_key,
        force,
        now,
        &SystemCredentialCipher,
    )
}

fn refresh_external_quotas_with(
    profile: &Path,
    raw: &Value,
    source_key: Option<&str>,
    force: bool,
    now: i64,
    cipher: &dyn CredentialCipher,
) -> Result<Value, &'static str> {
    let parsed = parse_settings(raw)?;
    let global_proxy = resolve_global_proxy(raw, cipher)?;
    if let Some((ref proxy_url, _)) = global_proxy
        && proxy_url.as_str().ok().is_some_and(is_socks_proxy_url)
    {
        return Err("unsupported_op");
    }
    let meta = ProfileMeta::load(profile, &parsed)?;
    let providers = load_quota_providers(profile)?;
    let targets = match source_key {
        None => providers.clone(),
        Some(sk) if !is_valid_source_key(sk) => return Err("invalid_request"),
        Some(sk) => {
            let m: Vec<_> = providers
                .iter()
                .filter(|p| p.source_key() == sk)
                .cloned()
                .collect();
            if m.is_empty() {
                return Err("not_found");
            }
            m
        }
    };
    let secrets = load_scoped_secrets(profile, &targets, cipher)?;
    refresh_external_targets(
        profile,
        &providers,
        &targets,
        &secrets,
        global_proxy.as_ref(),
        force,
        now,
    );
    let (limits, external_quotas) = cached_reconciled_quotas(profile, &meta);
    Ok(
        json!({ "action": "externalQuotas", "limits": limits, "externalQuotas": external_quotas, "quotaPrefs": read_quota_prefs(profile), "agentNames": meta.agent_names() }),
    )
}

pub(super) fn handle_refresh_limits(
    profile: &Path,
    raw: &Value,
    agent_id: Option<&str>,
    now: i64,
) -> Result<Refresh, &'static str> {
    refresh_limits_with(profile, raw, agent_id, now, &SystemCredentialCipher, None)
}

type CliProbeFn<'a> = &'a dyn Fn(&str, &str, i64) -> CliProbeResult;

fn refresh_limits_with(
    profile: &Path,
    raw: &Value,
    agent_id: Option<&str>,
    now: i64,
    cipher: &dyn CredentialCipher,
    cli_override: Option<CliProbeFn<'_>>,
) -> Result<Refresh, &'static str> {
    let parsed = parse_settings(raw)?;
    let a_set = parse_agent_settings(raw).map_err(|_| "request_failed")?;
    let global_proxy = resolve_global_proxy(raw, cipher)?;
    let meta = ProfileMeta::load(profile, &parsed)?;
    let prov_flags = read_agent_provider_flags(profile)?;
    let (sign_in_req, _) = read_agents_state(profile)?;
    let (ext_all, ext_secrets) = if agent_id.is_none() {
        let p = load_quota_providers(profile)?;
        let s = load_scoped_secrets(profile, &p, cipher)?;
        (p, s)
    } else {
        (Vec::new(), HashMap::new())
    };
    if agent_id.is_none()
        && !ext_all.is_empty()
        && let Some((ref proxy_url, _)) = global_proxy
        && proxy_url.as_str().ok().is_some_and(is_socks_proxy_url)
    {
        return Err("unsupported_op");
    }

    let mut reg: HashMap<String, String> = HashMap::new();
    if a_set.has_agents_key {
        for (id, info) in registered_agent_map(&a_set) {
            reg.insert(id, info.harness_id.to_owned());
        }
    } else {
        for (id, entry) in &parsed.registered_agents {
            if entry.hidden || entry.uninstalled {
                continue;
            }
            reg.insert(id.clone(), harness_of(id).to_owned());
        }
    }

    let mut ids: Vec<String> =
        agent_id.map_or_else(|| reg.keys().cloned().collect(), |t| vec![t.into()]);
    ids.sort();
    let mut targets = Vec::new();
    let mut refresh_failed = false;
    for id in ids {
        let Some(harness) = reg.get(&id) else {
            if agent_id.is_some() {
                return Err("not_found");
            }
            continue;
        };
        let (off, bound) = prov_flags.get(&id).copied().unwrap_or((false, false));
        if a_set.disabled_agents.contains(&id) || off || sign_in_req.contains(&id) {
            if agent_id.is_some() {
                return Err(if off {
                    "official_account_disabled"
                } else if sign_in_req.contains(&id) {
                    "auth_required"
                } else {
                    "agent_unavailable"
                });
            }
            continue;
        }
        if bound {
            if agent_id.is_some() {
                return Err("provider_account_required");
            }
            continue;
        }
        let h = harness.as_str();
        if matches!(h, "codex" | "antigravity") {
            let eff_proxy = resolve_agent_proxy(
                raw,
                a_set.agent_proxies.get(&id),
                global_proxy.as_ref(),
                cipher,
            )?;
            let launch = if cli_override.is_none() {
                // Unseal only this CLI's effective proxy. Keep its URL out of persisted settings.
                let mut adjusted;
                let settings = if let Some((url, bypass)) = &eff_proxy {
                    if !raw["agentProxies"].is_null() && !raw["agentProxies"].is_object() {
                        return Err("invalid_proxy");
                    }
                    adjusted = raw.clone();
                    adjusted["agentProxies"][id.as_str()] = json!({
                        "mode":"custom","url":url.as_str().map_err(|_| "invalid_proxy")?,
                        "noProxy":bypass
                    });
                    &adjusted
                } else {
                    raw
                };
                match agents::launch_turn(profile, settings, &id, None, None, None, true) {
                    Ok(launch) if launch.provider.is_none() => Some(launch),
                    Ok(_) => {
                        if agent_id.is_some() {
                            return Err("provider_account_required");
                        }
                        continue;
                    }
                    Err("agent_unavailable") if agent_id.is_none() => {
                        // An optional CLI need not be installed, but an old reading
                        // for an unavailable CLI must not look freshly confirmed.
                        refresh_failed |= meta.limits().iter().any(|card| card.id == id);
                        continue;
                    }
                    Err(err) => return Err(err),
                }
            } else {
                None
            };
            targets.push((id, h.to_owned(), launch));
        } else if agent_id.is_some() {
            return Err("unsupported_op");
        }
    }

    if agent_id.is_none() && !ext_all.is_empty() {
        refresh_external_targets(
            profile,
            &ext_all,
            &ext_all,
            &ext_secrets,
            global_proxy.as_ref(),
            true,
            now,
        );
    }
    let mut readings = Vec::new();
    for (id, h, launch) in targets {
        let out = match (cli_override, launch) {
            (Some(f), _) => f(&id, &h, now),
            (None, Some(launch)) => probe_installed_cli(&h, launch, now),
            _ => CliProbeResult::TransientFailure,
        };
        let mut g = lock_caches();
        let entry = g.entry(cache_key(profile)).or_default();
        match out {
            CliProbeResult::Authenticated {
                mut limits,
                balances,
                tier,
                email_hash,
            } => {
                limits.sort_by_key(|l| window_sort_rank(&l.window));
                let limits = apply_pools(limits);
                readings.push((
                    id.clone(),
                    limits
                        .iter()
                        .map(|limit| PlanLimit {
                            window: limit.window.clone(),
                            label: limit.label.clone(),
                            used_percent: Some(limit.used_percent),
                            resets_at: limit.resets_at,
                            state: limit.state.clone(),
                            observed_at: limit.observed_at,
                            extra_usage: limit.extra_usage,
                            models: limit.models.clone(),
                        })
                        .collect(),
                ));
                let card = (!limits.is_empty() || !balances.is_empty()).then(|| {
                    let name = meta
                        .agent_names()
                        .get(&id)
                        .cloned()
                        .or_else(|| default_harness_name(&h).map(str::to_owned))
                        .unwrap_or_else(|| id.clone());
                    let old_tier = meta
                        .limits()
                        .iter()
                        .find(|c| c.id == id)
                        .and_then(|c| c.tier.clone());
                    WirePlanCard {
                        id: id.clone(),
                        agent_id: id.clone(),
                        harness_id: h.clone(),
                        agent_name: Some(name.clone()),
                        name,
                        tier: tier.or(old_tier),
                        limits,
                        balances,
                    }
                });
                entry.cli.insert(id, (card, email_hash));
                entry.updated_at = entry.updated_at.max(now.max(0) as u64);
            }
            CliProbeResult::SignedOut | CliProbeResult::NoPlanLimits => {
                readings.push((id.clone(), Vec::new()));
                entry.cli.insert(id, (None, None));
                entry.updated_at = entry.updated_at.max(now.max(0) as u64);
            }
            CliProbeResult::TransientFailure if agent_id.is_some() => return Err("request_failed"),
            CliProbeResult::TransientFailure => refresh_failed = true,
        }
    }
    let (limits, external_quotas) = cached_reconciled_quotas(profile, &meta);
    Ok(Refresh {
        response: json!({ "action": "limits", "limits": limits, "externalQuotas": external_quotas, "quotaPrefs": read_quota_prefs(profile), "agentNames": meta.agent_names(), "refreshFailed": refresh_failed }),
        readings,
    })
}

// ---------------------------------------------------------------------------
// Providers, scoped vault secrets, proxy policy, URL derivation
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct QuotaProvider {
    id: String,
    name: String,
    endpoints: BTreeMap<String, String>,
    auth_kind: &'static str,
    headers: BTreeMap<String, String>,
    header_addresses: Option<Vec<String>>,
    quota_mode: &'static str,
    quota_url: Option<String>,
}
impl QuotaProvider {
    fn source_key(&self) -> String {
        format!("provider:{}", self.id)
    }
    fn signature(&self, sec: Option<&ScopedSecret>) -> String {
        let mut h = Sha256::new();
        for s in [
            self.quota_mode,
            self.quota_url.as_deref().unwrap_or(""),
            self.auth_kind,
        ] {
            h.update(s.as_bytes());
            h.update(b"\0");
        }
        for (k, v) in self.endpoints.iter().chain(&self.headers) {
            h.update(k.as_bytes());
            h.update(b"=");
            h.update(v.as_bytes());
            h.update(b"\0");
        }
        if let Some(k) = sec.and_then(|s| s.key.as_str()) {
            h.update(Sha256::digest(k.as_bytes()));
        }
        hex_lower(&h.finalize())
    }
}

fn read_bounded_file(path: &Path, max: u64) -> Result<Option<Vec<u8>>, &'static str> {
    let meta = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("request_failed"),
        Ok(m) => m,
    };
    if is_symlink_or_reparse(&meta) {
        return Err("operation_restricted");
    }
    if !meta.is_file() || meta.len() > max {
        return Err("request_failed");
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(0x0020_0000);
    }
    let file = opts.open(path).map_err(|_| "request_failed")?;
    let opened = file.metadata().map_err(|_| "request_failed")?;
    if is_symlink_or_reparse(&opened) {
        return Err("operation_restricted");
    }
    if !opened.is_file() {
        return Err("request_failed");
    }
    let mut buf = Vec::with_capacity((meta.len() as usize).min(65_536));
    file.take(max + 1)
        .read_to_end(&mut buf)
        .map_err(|_| "request_failed")?;
    (buf.len() as u64 <= max)
        .then_some(Some(buf))
        .ok_or("request_failed")
}

fn read_state_json(profile: &Path, file: &str) -> Result<Option<Value>, &'static str> {
    if profile.as_os_str().is_empty() {
        return Err("invalid_request");
    }
    for dir in [profile.to_path_buf(), profile.join("state")] {
        match fs::symlink_metadata(&dir) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("request_failed"),
            Ok(m) if is_symlink_or_reparse(&m) => return Err("operation_restricted"),
            Ok(m) if !m.is_dir() => return Err("request_failed"),
            Ok(_) => {}
        }
    }
    let Some(bytes) = read_bounded_file(&profile.join("state").join(file), MAX_STATE_BYTES)? else {
        return Ok(None);
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| "request_failed")
}

fn load_quota_providers(profile: &Path) -> Result<Vec<QuotaProvider>, &'static str> {
    let Some(root) = read_state_json(profile, "providers.json")? else {
        return Ok(Vec::new());
    };
    if root.get("version").and_then(Value::as_u64) != Some(1) {
        return Err("request_failed");
    }
    let items = root
        .get("providers")
        .and_then(Value::as_array)
        .ok_or("request_failed")?;
    let (mut out, mut seen) = (Vec::new(), HashSet::new());
    for p in items {
        let Some(id) = s_at(p, "id") else {
            continue;
        };
        let ok = !id.is_empty()
            && id.len() <= 64
            && matches!(id.as_bytes()[0], b'a'..=b'z' | b'0'..=b'9')
            && id
                .bytes()
                .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'));
        if b_at(p, "disabled") || !ok || !seen.insert(id.to_owned()) {
            continue;
        }
        let Some(spec) = p.get("quotaSpec") else {
            continue;
        };
        let mode = match s_at(spec, "mode") {
            Some("auto") => "auto",
            Some("kettu-v1") => "kettu-v1",
            _ => continue,
        };
        let url = s_at(spec, "url")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if mode == "kettu-v1" && url.is_none() {
            continue;
        }
        let Some(name) = s_at(p, "name").and_then(|s| safe_display_label(s, 120)) else {
            continue;
        };
        let endpoints = ["anthropic", "chat", "responses", "gemini"]
            .into_iter()
            .filter_map(|pr| {
                let u = p.get("endpoints").and_then(|e| s_at(e, pr))?.trim();
                (!u.is_empty()).then(|| (pr.into(), u.into()))
            })
            .collect();
        let headers = p
            .get("headers")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.into())))
            .collect();
        let header_addresses = p.get("headerAddresses").and_then(Value::as_array).map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        });
        let auth_kind = match s_at(p, "authKind") {
            Some("x-api-key") => "x-api-key",
            Some("none") => "none",
            _ => "bearer",
        };
        out.push(QuotaProvider {
            id: id.into(),
            name,
            endpoints,
            auth_kind,
            headers,
            header_addresses,
            quota_mode: mode,
            quota_url: url,
        });
    }
    Ok(out)
}

fn load_scoped_secrets(
    profile: &Path,
    targets: &[QuotaProvider],
    cipher: &dyn CredentialCipher,
) -> Result<HashMap<String, ScopedSecret>, &'static str> {
    let wanted: HashSet<&str> = targets
        .iter()
        .filter(|p| p.auth_kind != "none")
        .map(|p| p.id.as_str())
        .collect();
    if wanted.is_empty() {
        return Ok(HashMap::new());
    }
    let Some(bytes) = read_bounded_file(&profile.join("market-keys.json"), MAX_KEYS_BYTES)? else {
        return Ok(HashMap::new());
    };
    let root: Value = serde_json::from_slice(&bytes).map_err(|_| "request_failed")?;
    if root.get("version").and_then(Value::as_u64) != Some(3) {
        return Err("request_failed");
    }
    let encrypted = root
        .get("encrypted")
        .and_then(Value::as_bool)
        .ok_or("request_failed")?;
    let contents: Value = if encrypted {
        if !cipher.available() || cipher.plain_text() {
            return Err("operation_restricted");
        }
        let ct = B64
            .decode(s_at(&root, "contents").ok_or("request_failed")?)
            .map_err(|_| "request_failed")?;
        let mut plain = cipher.decrypt(&ct).map_err(|_| "request_failed")?;
        let parsed = serde_json::from_slice(&plain);
        zero_bytes(&mut plain);
        parsed.map_err(|_| "request_failed")?
    } else {
        root.get("contents").cloned().ok_or("request_failed")?
    };
    let Some(pk) = contents.get("providerKeys").and_then(Value::as_object) else {
        return Ok(HashMap::new());
    };
    let addrs = contents
        .get("providerKeyAddresses")
        .and_then(Value::as_object);
    Ok(wanted
        .into_iter()
        .filter_map(|id| {
            let k = pk
                .get(id)?
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 8192 && !has_forbidden_chars(s))?;
            let addresses = addrs
                .and_then(|m| m.get(id))
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(norm_addr).collect());
            Some((
                id.into(),
                ScopedSecret {
                    key: ProviderSecret::from_string(k.into()),
                    addresses,
                },
            ))
        })
        .collect())
}

fn norm_addr(raw: &str) -> String {
    let t = raw.trim();
    Url::parse(t)
        .ok()
        .and_then(|u| url_origin(&u).map(|o| format!("{o}{}", u.path().trim_end_matches('/'))))
        .unwrap_or_else(|| {
            t.split(['?', '#'])
                .next()
                .unwrap_or("")
                .trim_end_matches('/')
                .into()
        })
}

fn is_provider_held(p: &QuotaProvider, sec: Option<&ScopedSecret>) -> bool {
    let mut cur: Vec<String> = p.endpoints.values().map(|raw| norm_addr(raw)).collect();
    cur.sort();
    cur.dedup();
    if sec
        .and_then(|s| s.addresses.as_deref())
        .is_some_and(|e| !cur.iter().all(|a| e.contains(a)))
    {
        return true;
    }
    let sens = p.headers.iter().any(|(k, v)| {
        let (l, tv) = (k.trim().to_ascii_lowercase(), v.trim());
        [
            "api-key",
            "api_key",
            "apikey",
            "authorization",
            "auth",
            "token",
            "secret",
            "cookie",
            "password",
        ]
        .iter()
        .any(|n| l.contains(n))
            || (tv.len() >= 12
                && (tv.starts_with("Bearer ") || tv.starts_with("Basic ") || tv.starts_with("sk-")))
    });
    p.header_addresses.as_deref().is_some_and(|ha| {
        let norm_ha: Vec<String> = ha.iter().map(|s| norm_addr(s)).collect();
        sens && !cur.iter().all(|a| norm_ha.contains(a))
    })
}

fn is_socks_proxy_url(url: &str) -> bool {
    let low = url.trim().to_ascii_lowercase();
    low.starts_with("socks://") || low.starts_with("socks4://") || low.starts_with("socks5://")
}

fn decode_proxy_object(
    obj: &serde_json::Map<String, Value>,
    cipher: &dyn CredentialCipher,
) -> Result<Option<(SecretBytes, String)>, &'static str> {
    if obj.is_empty() {
        return Ok(None);
    }
    if let Some(mode) = obj.get("mode").and_then(Value::as_str) {
        match mode {
            "environment" | "off" | "direct" | "follow" => return Ok(None),
            "custom" => {}
            _ => return Err("request_failed"),
        }
    }
    let no_proxy = obj
        .get("noProxy")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    if let Some(sealed) = obj.get("sealedUrl").and_then(Value::as_str) {
        if !cipher.available() || cipher.plain_text() {
            return Err("operation_restricted");
        }
        let ct = B64.decode(sealed).map_err(|_| "request_failed")?;
        let plain = cipher.decrypt(&ct).map_err(|_| "request_failed")?;
        let secret = SecretBytes::new(plain);
        let url_str = secret.as_str().map_err(|_| "request_failed")?.trim();
        if url_str.is_empty() || Url::parse(url_str).is_err() {
            return Err("request_failed");
        }
        return Ok(Some((secret, no_proxy)));
    }
    let Some(url_str) = obj.get("url").and_then(Value::as_str).map(str::trim) else {
        return Err("request_failed");
    };
    if url_str.is_empty() || Url::parse(url_str).is_err() {
        return Err("request_failed");
    }
    Ok(Some((
        SecretBytes::new(url_str.as_bytes().to_vec()),
        no_proxy,
    )))
}

fn resolve_global_proxy(
    raw: &Value,
    cipher: &dyn CredentialCipher,
) -> Result<Option<(SecretBytes, String)>, &'static str> {
    if let Some(p) = raw.get("proxy").filter(|v| !v.is_null()) {
        let obj = p.as_object().ok_or("request_failed")?;
        if let Some(res) = decode_proxy_object(obj, cipher)? {
            return Ok(Some(res));
        }
    }
    if let Some(p) = raw.get("networkProxy").filter(|v| !v.is_null()) {
        let obj = p.as_object().ok_or("request_failed")?;
        return decode_proxy_object(obj, cipher);
    }
    Ok(None)
}

fn clone_proxy_pair(pair: &(SecretBytes, String)) -> (SecretBytes, String) {
    (SecretBytes::new(pair.0.as_bytes().to_vec()), pair.1.clone())
}

fn resolve_agent_proxy(
    raw: &Value,
    ap: Option<&Value>,
    global_proxy: Option<&(SecretBytes, String)>,
    cipher: &dyn CredentialCipher,
) -> Result<Option<(SecretBytes, String)>, &'static str> {
    if let Some(val) = ap.filter(|v| !v.is_null()) {
        let obj = val.as_object().ok_or("request_failed")?;
        match obj.get("mode").and_then(Value::as_str) {
            Some("environment" | "direct" | "off") => return Ok(None),
            Some("follow") => return Ok(global_proxy.map(clone_proxy_pair)),
            _ => return decode_proxy_object(obj, cipher),
        }
    }
    let _ = raw;
    Ok(global_proxy.map(clone_proxy_pair))
}
fn url_origin(u: &Url) -> Option<String> {
    let host = u.host_str()?;
    Some(u.port().map_or_else(
        || format!("{}://{host}", u.scheme()),
        |p| format!("{}://{host}:{p}", u.scheme()),
    ))
}

fn resolve_quota_url(p: &QuotaProvider) -> Option<Url> {
    let derived = || -> Option<String> {
        for proto in ["anthropic", "chat", "responses", "gemini"] {
            let Some(raw) = p.endpoints.get(proto) else {
                continue;
            };
            let Ok(u) = Url::parse(raw.trim()) else {
                continue;
            };
            if !matches!(u.scheme(), "http" | "https")
                || !u.username().is_empty()
                || u.password().is_some()
            {
                continue;
            }
            let origin = url_origin(&u)?;
            let mut path = u.path().trim_end_matches('/').to_owned();
            loop {
                let (prev, low) = (path.clone(), path.to_ascii_lowercase());
                if let Some(s) = [
                    "/chat/completions",
                    "/messages",
                    "/responses",
                    "/models",
                    "/openai",
                    "/anthropic",
                ]
                .iter()
                .find(|s| low.ends_with(*s))
                {
                    path.truncate(path.len() - s.len());
                } else if let Some(pos) = path.rfind('/')
                    && let Some(r) = path[pos + 1..].to_ascii_lowercase().strip_prefix('v')
                {
                    let d = r.bytes().take_while(u8::is_ascii_digit).count();
                    if d > 0
                        && (r[d..].is_empty()
                            || r[d..]
                                .strip_prefix("beta")
                                .is_some_and(|b| b.bytes().all(|c| c.is_ascii_digit())))
                    {
                        path.truncate(pos);
                    }
                }
                path = path.trim_end_matches('/').to_owned();
                if path == prev {
                    break;
                }
            }
            return Some(format!("{origin}{path}/v1/kettu/quotas"));
        }
        None
    };
    let raw = if p.quota_mode == "kettu-v1" {
        p.quota_url.clone().or_else(derived)
    } else {
        derived()
    }?;
    let u = Url::parse(raw.trim()).ok()?;
    (matches!(u.scheme(), "http" | "https") && u.username().is_empty() && u.password().is_none())
        .then_some(u)
}

// ---------------------------------------------------------------------------
// Bounded HTTP fetch + external quota v1 parser
// ---------------------------------------------------------------------------

fn refresh_external_targets(
    profile: &Path,
    all: &[QuotaProvider],
    targets: &[QuotaProvider],
    secrets: &HashMap<String, ScopedSecret>,
    proxy: Option<&(SecretBytes, String)>,
    force: bool,
    now: i64,
) {
    let key = cache_key(profile);
    let active: HashSet<String> = all.iter().map(QuotaProvider::source_key).collect();
    lock_caches()
        .entry(key.clone())
        .or_default()
        .external
        .retain(|k, _| active.contains(k));
    for p in targets {
        let (sk, sec) = (p.source_key(), secrets.get(&p.id));
        let sig = p.signature(sec);
        let skip = lock_caches()
            .get(&key)
            .and_then(|c| c.external.get(&sk))
            .is_some_and(|e| !force && e.signature == sig && e.next_allowed_at > now);
        if skip {
            continue;
        }
        let res = (!is_provider_held(p, sec))
            .then(|| {
                resolve_quota_url(p).and_then(|u| fetch_provider_quota(p, sec, proxy, &u, now))
            })
            .flatten();
        let mut g = lock_caches();
        let cache = g.entry(key.clone()).or_default();
        let entry = if let Some((cards, next_secs)) = res {
            let secs = next_secs
                .unwrap_or(MIN_REFRESH_SECS)
                .clamp(MIN_REFRESH_SECS, MAX_REFRESH_SECS);
            ExtCacheEntry {
                provider_id: p.id.clone(),
                title: p.name.clone(),
                cards,
                read_at: Some(now),
                failed: false,
                next_allowed_at: now.saturating_add(secs as i64 * 1_000),
                failures: 0,
                signature: sig,
            }
        } else {
            let prev = cache.external.get(&sk).filter(|e| e.signature == sig);
            let failures = prev.map_or(1, |e| e.failures.saturating_add(1));
            let backoff = MIN_REFRESH_SECS
                .saturating_mul(1u64.checked_shl(failures.clamp(1, 16)).unwrap_or(u64::MAX))
                .min(MAX_REFRESH_SECS);
            ExtCacheEntry {
                provider_id: p.id.clone(),
                title: p.name.clone(),
                cards: prev.map(|e| e.cards.clone()).unwrap_or_default(),
                read_at: prev.and_then(|e| e.read_at),
                failed: true,
                next_allowed_at: now.saturating_add(backoff as i64 * 1_000),
                failures,
                signature: sig,
            }
        };
        cache.external.insert(sk, entry);
        cache.updated_at = cache.updated_at.max(now.max(0) as u64).saturating_add(1);
    }
}

fn fetch_provider_quota(
    p: &QuotaProvider,
    sec: Option<&ScopedSecret>,
    proxy: Option<&(SecretBytes, String)>,
    url: &Url,
    now: i64,
) -> Option<(Vec<ExtCard>, Option<u64>)> {
    let loopback = url
        .host_str()
        .map(|s| s.trim_matches(['[', ']']).to_ascii_lowercase())
        .is_some_and(|h| {
            h == "localhost" || h.ends_with(".localhost") || h == "::1" || h.starts_with("127.")
        });
    let mut b = Client::builder()
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(TIMEOUT);
    if loopback {
        b = b.no_proxy();
    } else if let Some((proxy_url, no_proxy)) = proxy
        && let Ok(url_str) = proxy_url.as_str()
    {
        let mut req_proxy = Proxy::all(url_str).ok()?;
        if !no_proxy.is_empty() {
            req_proxy = req_proxy.no_proxy(NoProxy::from_string(no_proxy));
        }
        b = b.proxy(req_proxy);
    }
    let mut headers = HeaderMap::new();
    for (k, v) in &p.headers {
        if let (Ok(n), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            headers.insert(n, val);
        }
    }
    if !headers.contains_key(ACCEPT) {
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
    }
    if let Some(k) = sec.and_then(|s| s.key.as_str()) {
        if p.auth_kind == "x-api-key"
            && !headers.contains_key("x-api-key")
            && let Ok(v) = HeaderValue::from_str(k)
        {
            headers.insert(HeaderName::from_static("x-api-key"), v);
        } else if p.auth_kind == "bearer"
            && !headers.contains_key(AUTHORIZATION)
            && let Ok(v) = HeaderValue::from_str(&format!("Bearer {k}"))
        {
            headers.insert(AUTHORIZATION, v);
        }
    }
    let mut resp = b
        .build()
        .ok()?
        .get(url.clone())
        .headers(headers)
        .send()
        .ok()?;
    if resp.status().is_redirection() || !resp.status().is_success() {
        return None;
    }
    let mut raw = Vec::new();
    (&mut resp)
        .take((MAX_HTTP_BYTES + 1) as u64)
        .read_to_end(&mut raw)
        .ok()?;
    (raw.len() <= MAX_HTTP_BYTES)
        .then(|| serde_json::from_slice(&raw).ok())
        .flatten()
        .and_then(|v| parse_external_response(&v, p, now))
}

fn parse_external_response(
    raw: &Value,
    p: &QuotaProvider,
    now: i64,
) -> Option<(Vec<ExtCard>, Option<u64>)> {
    if raw.get("version").and_then(Value::as_u64) != Some(1) {
        return None;
    }
    let next_secs = f_at(raw, "nextRefreshSeconds")
        .map(|v| (v.round().max(0.0) as u64).clamp(15, MAX_REFRESH_SECS));
    let sk = p.source_key();
    let (mut seen, mut out) = (HashSet::new(), Vec::new());
    for c in raw.get("cards")?.as_array()?.iter().take(64) {
        let Some(id) = s_at(c, "id").map(str::trim).filter(|s| {
            !s.is_empty()
                && s.len() <= 96
                && s.bytes().all(|b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'/' | b'-')
                })
        }) else {
            continue;
        };
        let Some(title) = seen
            .insert(id.to_owned())
            .then(|| s_at(c, "title").and_then(|s| safe_display_label(s, 120)))
            .flatten()
        else {
            continue;
        };
        let brand = s_at(c, "brand").and_then(canonical_quota_brand);
        let tier = s_at(c, "tier").and_then(|s| safe_display_label(s, 48));
        let pooled_count = c
            .get("pooled")
            .and_then(|pl| pl.get("count"))
            .and_then(Value::as_u64)
            .filter(|&n| (2..=10_000).contains(&n))
            .map(|n| n as u32);
        let obs = opt_pos_i64(c.get("observedAt")).unwrap_or(now);
        let mut seen_w = HashSet::new();
        let mut limits: Vec<_> = c
            .get("limits")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(16)
            .filter_map(|l| {
                let win = safe_display_label(s_at(l, "window")?, 80)?;
                let lbl = s_at(l, "label")
                    .and_then(|s| safe_display_label(s, 80))
                    .unwrap_or_else(|| win.clone());
                let used = (f_at(l, "usedPercent")?.clamp(0.0, 100.0) * 100.0).round() / 100.0;
                let resets = match l.get("resetsAt") {
                    None | Some(Value::Null) => None,
                    Some(rv) => Some(opt_pos_i64(Some(rv))?),
                };
                let st = match s_at(l, "state") {
                    Some(s @ ("ok" | "warning" | "reached")) => s,
                    _ if used >= 100.0 => "reached",
                    _ if used >= 90.0 => "warning",
                    _ => "ok",
                };
                let mut wl = wire_limit(
                    win,
                    lbl,
                    st,
                    used,
                    resets,
                    opt_pos_i64(l.get("observedAt")).unwrap_or(obs),
                );
                wl.extra_usage = b_at(l, "extraUsage");
                wl.amount = l.get("amount").and_then(|a| {
                    let (u, t, unit) = (
                        f_at(a, "used")?,
                        f_at(a, "total")?,
                        safe_display_label(s_at(a, "unit")?, 24)?,
                    );
                    (u >= 0.0 && t > 0.0).then_some(WirePlanAmount {
                        used: u,
                        total: t,
                        unit,
                    })
                });
                wl.models = l
                    .get("models")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .take(32)
                    .filter_map(|m| m.as_str().and_then(|s| safe_display_label(s, 80)))
                    .collect();
                seen_w.insert(wl.window.clone()).then_some(wl)
            })
            .collect();
        limits.sort_by_key(|l| window_sort_rank(&l.window));
        let limits = apply_pools(limits);
        let balances: Vec<_> = c
            .get("balances")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(8)
            .filter_map(|b| {
                Some(WirePlanBalance {
                    label: safe_display_label(s_at(b, "label")?, 60)?,
                    amount: (f_at(b, "amount")? * 10_000.0).round() / 10_000.0,
                    currency: safe_display_label(s_at(b, "currency")?, 16)?,
                })
            })
            .collect();
        let state = match s_at(c, "state") {
            Some("stale") => "stale",
            Some("error") => "error",
            _ => "ready",
        };
        if limits.is_empty() && balances.is_empty() && state != "error" {
            continue;
        }
        let identity_hash = if pooled_count.is_some() {
            None
        } else if let Some(h) = s_at(c, "accountIdentityHash")
            .map(str::trim)
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            Some(h.to_ascii_lowercase())
        } else {
            s_at(c, "accountEmail")
                .zip(brand.as_deref())
                .and_then(|(e, b)| quota_account_identity_hash(b, e))
        };
        out.push(ExtCard {
            key: format!("ext:{sk}:{id}"),
            skip_in_ring: false,
            id: id.into(),
            source_key: sk.clone(),
            source_kind: "provider",
            source_title: p.name.clone(),
            title,
            brand,
            tier,
            pooled_count,
            identity_hash,
            limits,
            balances,
            state,
            has_error: s_at(c, "error").is_some_and(|s| !s.trim().is_empty()),
            observed_at: obs,
            active_route: c.get("route").is_some_and(|r| b_at(r, "active")),
            provider_id: p.id.clone(),
            provenance: Vec::new(),
        });
    }
    Some((out, next_secs))
}

// ---------------------------------------------------------------------------
// Global N-to-1 reconciliation & denoising
// ---------------------------------------------------------------------------

pub(super) fn canonical_quota_brand(raw: &str) -> Option<String> {
    let c = slugify(raw).replace('_', "-");
    if c.is_empty() || c.len() > 32 {
        return None;
    }
    Some(
        match c.as_str() {
            "claude" | "claude-code" | "anthropic" => "claude",
            "codex" | "openai" | "chatgpt" => "codex",
            "antigravity" | "agy" | "agy-cli" => "antigravity",
            "gemini" | "gemini-cli" | "google" => "gemini",
            "copilot" | "github-copilot" | "copilot-cli" => "copilot",
            "kimi" | "kimi-code" => "kimi",
            "glm" | "zhipu" => "glm",
            "grok" | "grok-build" => "grok",
            "minimax" | "minimax-code" => "minimax",
            "qwen" | "qwen-code" => "qwen",
            "cursor" | "cursor-cli" => "cursor",
            other => other,
        }
        .into(),
    )
}

pub(super) fn quota_account_identity_hash(brand: &str, email: &str) -> Option<String> {
    let (b, e) = (
        canonical_quota_brand(brand)?,
        email.trim().to_ascii_lowercase(),
    );
    if e.is_empty() || !e.contains('@') || e.len() > 320 {
        return None;
    }
    let mut h = Sha256::new();
    for part in ["kettu:quota-account:v1\0", b.as_str(), "\0", e.as_str()] {
        h.update(part.as_bytes());
    }
    Some(hex_lower(&h.finalize()))
}
fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn prov_json(kind: &str, sk: &str, title: &str, obs: Option<i64>, winner: bool) -> Value {
    json!({ "kind": kind, "sourceKey": sk, "title": title, "observedAt": obs, "winner": winner })
}
fn clear_winners(items: &mut [Value]) {
    for p in items {
        if let Some(o) = p.as_object_mut() {
            o.insert("winner".into(), json!(false));
        }
    }
}

fn reconcile_output(
    meta: &ProfileMeta,
    cli: &HashMap<String, (Option<WirePlanCard>, Option<String>)>,
    disk_hashes: &HashMap<String, String>,
    ext: &HashMap<String, ExtCacheEntry>,
    updated_at: u64,
) -> (Vec<WirePlanCardOut>, WireExternalQuotasOut) {
    let (mut seen, mut native) = (HashSet::new(), Vec::new());
    for c in meta.limits() {
        seen.insert(c.id.clone());
        match cli.get(&c.id) {
            Some((Some(lc), _)) => native.push(lc.clone().into()),
            Some((None, _)) => {}
            None => native.push(c.clone().into()),
        }
    }
    let mut extra: Vec<_> = cli.keys().filter(|k| !seen.contains(*k)).collect();
    extra.sort();
    for id in extra {
        if let Some(c) = &cli[id].0 {
            native.push(c.clone().into());
        }
    }
    if ext.is_empty() {
        return (native, WireExternalQuotasOut::default());
    }

    let (mut by_hash, mut ambig) = (HashMap::new(), HashSet::new());
    for (i, n) in native
        .iter()
        .enumerate()
        .filter(|(_, n)| n.card.id == n.card.agent_id)
    {
        let h = cli
            .get(&n.card.id)
            .and_then(|e| e.1.clone())
            .or_else(|| disk_hashes.get(&n.card.id).cloned());
        if let Some(h) = h
            && by_hash.insert(h.clone(), i).is_some()
        {
            ambig.insert(h);
        }
    }
    for h in ambig {
        by_hash.remove(&h);
    }

    let mut sks: Vec<&String> = ext.keys().collect();
    sks.sort();
    let (mut merged_src, mut total_src, mut total_merged) =
        (HashMap::new(), HashMap::new(), 0usize);
    let mut native_obs: Vec<i64> = native
        .iter()
        .map(|n| {
            n.card
                .limits
                .iter()
                .map(|l| l.observed_at)
                .max()
                .unwrap_or(0)
        })
        .collect();
    let (mut ext_win, mut by_src): (
        HashMap<String, (String, ExtCard)>,
        HashMap<String, Vec<ExtCard>>,
    ) = Default::default();

    for sk in &sks {
        let e = &ext[*sk];
        for raw in &e.cards {
            let mut card = raw.clone();
            if e.failed {
                card.state = "error";
                card.has_error = true;
            }
            *total_src.entry((*sk).clone()).or_insert(0usize) += 1;
            let Some(hash) = card
                .identity_hash
                .clone()
                .filter(|_| card.pooled_count.is_none())
            else {
                card.provenance.push(prov_json(
                    "provider",
                    &card.source_key,
                    &card.source_title,
                    Some(card.observed_at),
                    true,
                ));
                by_src.entry((*sk).clone()).or_default().push(card);
                continue;
            };
            if let Some(&ni) = by_hash.get(&hash) {
                total_merged += 1;
                *merged_src.entry((*sk).clone()).or_insert(0usize) += 1;
                let t = &mut native[ni];
                if t.provenance.is_empty() {
                    t.provenance.push(prov_json(
                        "native",
                        &t.card.id,
                        &t.card.name,
                        (native_obs[ni] > 0).then_some(native_obs[ni]),
                        true,
                    ));
                }
                t.merged_external_count += 1;
                if t.card.balances.is_empty() {
                    t.card.balances = card.balances.clone();
                }
                let wins = card.state != "error"
                    && !card.limits.is_empty()
                    && (t.card.limits.is_empty() || card.observed_at > native_obs[ni]);
                if wins {
                    clear_winners(&mut t.provenance);
                    t.card.limits = card.limits.clone();
                    native_obs[ni] = card.observed_at;
                }
                t.provenance.push(prov_json(
                    "provider",
                    &card.source_key,
                    &card.source_title,
                    Some(card.observed_at),
                    wins,
                ));
            } else if let Some((w_sk, w_c)) = ext_win.get_mut(&hash) {
                total_merged += 1;
                let wins = card.state != "error"
                    && !card.limits.is_empty()
                    && ((w_c.state == "error" || w_c.limits.is_empty())
                        || card.observed_at > w_c.observed_at);
                let p_ent = prov_json(
                    "provider",
                    &card.source_key,
                    &card.source_title,
                    Some(card.observed_at),
                    wins,
                );
                if wins {
                    *merged_src.entry(w_sk.clone()).or_insert(0usize) += 1;
                    let mut prov = std::mem::take(&mut w_c.provenance);
                    clear_winners(&mut prov);
                    prov.push(p_ent);
                    if card.balances.is_empty() {
                        card.balances = w_c.balances.clone();
                    }
                    card.provenance = prov;
                    *w_sk = (*sk).clone();
                    *w_c = card;
                } else {
                    *merged_src.entry((*sk).clone()).or_insert(0usize) += 1;
                    if w_c.balances.is_empty() {
                        w_c.balances = card.balances.clone();
                    }
                    w_c.provenance.push(p_ent);
                }
            } else {
                card.provenance.push(prov_json(
                    "provider",
                    &card.source_key,
                    &card.source_title,
                    Some(card.observed_at),
                    true,
                ));
                ext_win.insert(hash, ((*sk).clone(), card));
            }
        }
    }
    for (_, (sk, card)) in ext_win {
        by_src.entry(sk).or_default().push(card);
    }

    let (mut groups, mut hidden_merged) = (Vec::new(), 0usize);
    for sk in sks {
        let e = &ext[sk];
        let mut cards = by_src.remove(sk).unwrap_or_default();
        let has_rep = cards
            .iter()
            .any(|c| c.pooled_count.is_some() || c.active_route);
        for c in &mut cards {
            c.skip_in_ring = has_rep && c.pooled_count.is_none() && !c.active_route;
        }
        let merged = merged_src.get(sk).copied().unwrap_or(0);
        let hidden = cards.is_empty()
            && merged > 0
            && merged >= total_src.get(sk).copied().unwrap_or(0)
            && !e.failed;
        if hidden {
            hidden_merged += 1;
        }
        groups.push(json!({
            "source": { "sourceKey": sk, "kind": "provider", "id": e.provider_id, "providerId": e.provider_id, "title": e.title, "state": if e.failed { "error" } else { "ready" }, "readAt": e.read_at, "hasError": e.failed, "minRefreshSeconds": MIN_REFRESH_SECS },
            "cards": cards, "mergedCount": merged, "hiddenBecauseAllMerged": hidden,
        }));
    }
    (
        native,
        WireExternalQuotasOut {
            groups,
            hidden_merged_count: hidden_merged,
            total_merged_count: total_merged,
            updated_at,
        },
    )
}

// ---------------------------------------------------------------------------
// Installed CLI probes (`codex` & `antigravity`)
// ---------------------------------------------------------------------------

#[derive(Debug)]
enum CliProbeResult {
    Authenticated {
        limits: Vec<WirePlanLimit>,
        balances: Vec<WirePlanBalance>,
        tier: Option<String>,
        email_hash: Option<String>,
    },
    SignedOut,
    NoPlanLimits,
    TransientFailure,
}

fn quota_args(harness: &str, mut args: Vec<String>) -> Option<Vec<String>> {
    match harness {
        "codex" if args.last().is_some_and(|a| a == "app-server") => Some(args),
        "antigravity" => {
            let pos = args.iter().position(|a| a == "acp")?;
            args.splice(pos..=pos, ["usage".to_owned(), "--json".to_owned()]);
            Some(args)
        }
        _ => None,
    }
}

fn probe_installed_cli(harness: &str, launch: agents::TurnLaunch, now: i64) -> CliProbeResult {
    let Ok(neutral) = tempfile::Builder::new()
        .prefix("kettu-usage-probe-")
        .tempdir()
    else {
        return CliProbeResult::TransientFailure;
    };
    let Some(args) = quota_args(harness, launch.args) else {
        return CliProbeResult::TransientFailure;
    };
    let dl = Instant::now() + TIMEOUT;
    match harness {
        "codex" => probe_codex_limits(
            &launch.program,
            &args,
            neutral.path(),
            &launch.environment,
            now,
            dl,
        ),
        "antigravity" => probe_agy_limits(
            &launch.program,
            &args,
            neutral.path(),
            &launch.environment,
            now,
            dl,
        ),
        _ => CliProbeResult::TransientFailure,
    }
}

fn probe_codex_limits(
    prog: &Path,
    args: &[String],
    cwd: &Path,
    env: &Environment,
    now: i64,
    dl: Instant,
) -> CliProbeResult {
    let Ok(mut child) = GuardedChild::spawn(prog, args, cwd, env, Stdio::piped(), Stdio::null())
    else {
        return CliProbeResult::TransientFailure;
    };
    let (Some(mut stdin), Some(stdout)) = (child.child.stdin.take(), child.child.stdout.take())
    else {
        return CliProbeResult::TransientFailure;
    };
    let (tx, rx) = mpsc::sync_channel::<Option<String>>(32);
    let reader = thread::spawn(move || {
        let mut r = BufReader::new(stdout);
        while let Some(b) = read_bounded_line(&mut r, MAX_RPC_LINE) {
            if let Ok(t) = String::from_utf8(b)
                && tx.send(Some(t)).is_err()
            {
                return;
            }
        }
        let _ = tx.send(None);
    });
    let mut seq = 1u64;
    let out = (|| -> Result<CliProbeResult, i64> {
        let init = rpc_call(
            &mut stdin,
            &rx,
            &mut seq,
            "initialize",
            json!({ "clientInfo": { "name": "Oinas", "title": "Oinas", "version": APP_VER }, "capabilities": { "experimentalApi": true, "requestAttestation": false } }),
            dl,
        )?;
        if let Some(ver) = s_at(&init, "userAgent")
            .and_then(|s| s.split_once('/'))
            .and_then(|(_, r)| r.split_whitespace().next())
            && version_lt(ver, CODEX_MIN_VERSION)
        {
            return Err(-1);
        }
        writeln!(stdin, r#"{{"jsonrpc":"2.0","method":"initialized"}}"#)
            .and_then(|()| stdin.flush())
            .map_err(|_| -1_i64)?;
        let acc = rpc_call(
            &mut stdin,
            &rx,
            &mut seq,
            "account/read",
            json!({ "refreshToken": false }),
            dl,
        )?;
        let Some(a) = acc.get("account").filter(|v| v.is_object()) else {
            return Ok(if b_at(&acc, "requiresOpenaiAuth") {
                CliProbeResult::SignedOut
            } else {
                CliProbeResult::NoPlanLimits
            });
        };
        if s_at(a, "type") != Some("chatgpt") {
            return Ok(CliProbeResult::NoPlanLimits);
        }
        let rl = rpc_call(
            &mut stdin,
            &rx,
            &mut seq,
            "account/rateLimits/read",
            json!({}),
            dl,
        )?;
        let (limits, balances) = map_codex_limits(&rl, now);
        Ok(CliProbeResult::Authenticated {
            limits,
            balances,
            tier: Some(chat_gpt_plan_label(s_at(a, "planType"))),
            email_hash: s_at(a, "email").and_then(|e| quota_account_identity_hash("codex", e)),
        })
    })();
    drop(stdin);
    drop(rx);
    if !child.wait_until(Instant::now() + Duration::from_millis(250)) {
        child.terminate();
    }
    let _ = reader.join();
    match out {
        Ok(r) => r,
        Err(-32000) => CliProbeResult::SignedOut,
        Err(_) => CliProbeResult::TransientFailure,
    }
}

fn rpc_call(
    stdin: &mut std::process::ChildStdin,
    rx: &mpsc::Receiver<Option<String>>,
    seq: &mut u64,
    method: &str,
    params: Value,
    dl: Instant,
) -> Result<Value, i64> {
    let id = *seq;
    *seq += 1;
    writeln!(
        stdin,
        "{}",
        json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
    )
    .and_then(|()| stdin.flush())
    .map_err(|_| -1i64)?;
    for _ in 0..128 {
        let rem = dl.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return Err(-2);
        }
        let Ok(Some(line)) = rx.recv_timeout(rem) else {
            return Err(-2);
        };
        let Ok(Value::Object(o)) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if o.get("method").and_then(Value::as_str).is_some() {
            if let Some(rid) = o.get("id").filter(|v| !v.is_null()) {
                let _ = writeln!(stdin, "{}", json!({ "jsonrpc": "2.0", "id": rid, "error": { "code": -32601, "message": "Unsupported" } })).and_then(|()| stdin.flush());
            }
            continue;
        }
        let ok = match o.get("id") {
            Some(Value::Number(n)) => n.as_u64() == Some(id),
            Some(Value::String(s)) => s.parse::<u64>().ok() == Some(id),
            _ => false,
        };
        if !ok {
            continue;
        }
        if let Some(err) = o.get("error").and_then(Value::as_object) {
            return Err(err.get("code").and_then(Value::as_i64).unwrap_or(-32603));
        }
        return Ok(o.get("result").cloned().unwrap_or(Value::Null));
    }
    Err(-1)
}

fn map_codex_limits(resp: &Value, now: i64) -> (Vec<WirePlanLimit>, Vec<WirePlanBalance>) {
    let top = resp.get("rateLimits").filter(|v| v.is_object());
    let mut snaps: Vec<&Value> = resp
        .get("rateLimitsByLimitId")
        .and_then(Value::as_object)
        .map(|m| m.values().filter(|v| v.is_object()).collect())
        .unwrap_or_default();
    if snaps.is_empty()
        && let Some(t) = top
    {
        snaps.push(t);
    }
    let ordinary = b_at(resp, "ordinaryUsageAllowed");
    let (mut limits, mut balances) = (Vec::new(), Vec::new());
    for s in snaps {
        let id = s_at(s, "limitId").unwrap_or("codex");
        let pool = (id != "codex").then(|| s_at(s, "limitName").unwrap_or(id));
        let mut cur = Vec::new();
        for (f, fb) in [("primary", "usage"), ("secondary", "usage_secondary")] {
            let Some(w) = s.get(f) else {
                continue;
            };
            let Some(used) = f_at(w, "usedPercent").map(|u| u.clamp(0.0, 100.0)) else {
                continue;
            };
            let (bw, bl) = match f_at(w, "windowDurationMins").filter(|&m| m > 0.0) {
                Some(m) if (m - 300.0).abs() < 0.5 => ("five_hour".into(), "5-hour".into()),
                Some(m) if (m - 10_080.0).abs() < 0.5 => ("seven_day".into(), "Weekly".into()),
                Some(m) if m < 60.0 => {
                    let n = m.round() as u64;
                    (format!("{n}_minute"), format!("{n}-minute"))
                }
                Some(m) if m < 1_440.0 => {
                    let n = (m / 60.0).round() as u64;
                    (format!("{n}_hour"), format!("{n}-hour"))
                }
                Some(m) if m < 10_080.0 => {
                    let n = (m / 1_440.0).round() as u64;
                    (format!("{n}_day"), format!("{n}-day"))
                }
                Some(m) if m <= 44_640.0 => ("monthly".into(), "Monthly".into()),
                Some(_) => ("annual".into(), "Annual".into()),
                None => (fb.into(), "Usage".into()),
            };
            let (wid, lbl) = pool.map_or((bw.clone(), bl.clone()), |p| {
                (format!("{}_{bw}", slugify(p)), format!("{bl} \u{00b7} {p}"))
            });
            let resets = f_at(w, "resetsAt").filter(|&v| v > 0.0).map(|v| {
                if v < 1e12 {
                    (v * 1000.0) as i64
                } else {
                    v as i64
                }
            });
            if !cur.iter().any(|k: &WirePlanLimit| k.window == wid) {
                cur.push(wire_limit(
                    wid,
                    lbl,
                    if used >= 100.0 { "reached" } else { "ok" },
                    used,
                    resets,
                    now,
                ));
            }
        }
        let cr = s
            .get("credits")
            .filter(|v| v.is_object())
            .or_else(|| top.and_then(|t| t.get("credits")).filter(|v| v.is_object()));
        let blocked =
            s.get("allowed").and_then(Value::as_bool) == Some(false) || b_at(s, "limitReached");
        let allowed = b_at(s, "allowed") || (ordinary && s.get("allowed").is_none());
        if let Some(c) = cr {
            let (unlim, has_cr, depl) = (
                b_at(c, "unlimited"),
                b_at(c, "hasCredits"),
                b_at(c, "overageLimitReached"),
            );
            if let Some((amt, unit)) = parse_codex_amount(c.get("balance"))
                && has_cr
                && (amt > 0.0 || cur.is_empty())
            {
                let currency = unit.unwrap_or("credits").to_owned();
                if !balances
                    .iter()
                    .any(|b: &WirePlanBalance| b.label == "Balance" && b.currency == currency)
                {
                    balances.push(WirePlanBalance {
                        label: "Balance".into(),
                        amount: amt,
                        currency,
                    });
                }
            }
            if !depl && (unlim || has_cr) && !blocked && (allowed || unlim) {
                for l in &mut cur {
                    if l.used_percent >= 100.0 || l.state == "reached" {
                        l.state = "reached".into();
                        l.extra_usage = true;
                    }
                }
            }
        }
        for l in cur {
            if !limits.iter().any(|k: &WirePlanLimit| k.window == l.window) {
                limits.push(l);
            }
        }
    }
    (limits, balances)
}

fn parse_codex_amount(raw: Option<&Value>) -> Option<(f64, Option<&'static str>)> {
    match raw? {
        Value::Number(n) => n
            .as_f64()
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|v| (v, None)),
        Value::String(s) => {
            let l = s.trim().to_ascii_lowercase();
            let unit = if l.starts_with('$') || l.starts_with("us$") || l.ends_with("usd") {
                Some("USD")
            } else if l.ends_with("credit") || l.ends_with("credits") {
                Some("credits")
            } else {
                None
            };
            let num: String = s
                .chars()
                .filter(|c| c.is_ascii_digit() || *c == '.')
                .collect();
            num.parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && *v >= 0.0)
                .map(|v| (v, unit))
        }
        _ => None,
    }
}

fn probe_agy_limits(
    prog: &Path,
    args: &[String],
    cwd: &Path,
    env: &Environment,
    now: i64,
    dl: Instant,
) -> CliProbeResult {
    let mut e = env.clone();
    e.insert("AGY_CLI_DISABLE_AUTO_UPDATE".into(), Some("true".into()));
    let Ok((stdout, stderr)) = run_bounded_cli(prog, args, cwd, &e, dl) else {
        return CliProbeResult::TransientFailure;
    };
    let low = format!("{stdout}\n{stderr}").to_ascii_lowercase();
    if [
        "authentication required",
        "please sign in to view account usage",
        "invalid_grant",
    ]
    .iter()
    .any(|m| low.contains(m))
    {
        return CliProbeResult::SignedOut;
    }
    let Ok(r) = serde_json::from_str::<Value>(&stdout) else {
        return CliProbeResult::TransientFailure;
    };
    let Some(data) = (s_at(&r, "status") == Some("SUCCESS"))
        .then(|| r.get("command"))
        .flatten()
        .filter(|c| s_at(c, "name") == Some("usage"))
        .and_then(|c| c.get("data"))
    else {
        return CliProbeResult::TransientFailure;
    };
    let (mut limits, mut balances, mut seen) = (Vec::new(), Vec::new(), HashSet::new());
    for g in data
        .get("groups")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(name) = s_at(g, "name").map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let mut models = Vec::new();
        let mut push_m = |raw: &str| {
            if let Some(s) = safe_display_label(raw.trim().trim_end_matches('.'), 80)
                && !models.contains(&s)
                && models.len() < 32
            {
                models.push(s);
            }
        };
        for m in g
            .get("models")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(s) = m
                .as_str()
                .or_else(|| s_at(m, "name").or_else(|| s_at(m, "id")))
            {
                push_m(s);
            }
        }
        for l in s_at(g, "description").unwrap_or("").lines() {
            if let Some(rest) = l.trim().strip_prefix("Models within this group:") {
                for m in rest.split(',') {
                    push_m(m);
                }
            }
        }
        for b in g
            .get("buckets")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let resets = s_at(b, "reset_time")
                .and_then(|s| OffsetDateTime::parse(s.trim(), &Rfc3339).ok())
                .map(|dt| (dt.unix_timestamp_nanos() / 1_000_000) as i64)
                .filter(|&ms| ms > 0);
            let kind = match s_at(b, "window")
                .map(|s| s.trim().to_ascii_lowercase())
                .as_deref()
            {
                Some("5h" | "5-hour" | "five_hour") => Some(("five_hour", "5-hour")),
                Some("weekly" | "7d" | "1w" | "seven_day") => Some(("seven_day", "Weekly")),
                None => resets.map(|r| {
                    if r <= now + 6 * 3_600_000 {
                        ("five_hour", "5-hour")
                    } else {
                        ("seven_day", "Weekly")
                    }
                }),
                _ => None,
            };
            let left = f_at(b, "remaining_fraction").or_else(|| {
                (b_at(b, "disabled") || (kind.is_some() && resets.is_some_and(|r| r > now)))
                    .then_some(0.0)
            });
            if let Some(frac) = left.filter(|&v| v >= 0.0) {
                let used = ((1.0 - frac.min(1.0)) * 10_000.0).round() / 100.0;
                let (win, lbl) = kind.map_or_else(
                    || {
                        (
                            format!("{}_usage", slugify(name)),
                            format!("Usage \u{00b7} {name}"),
                        )
                    },
                    |(wk, wl)| {
                        (
                            format!("{wk}_{}", slugify(name)),
                            format!("{wl} \u{00b7} {name}"),
                        )
                    },
                );
                if seen.insert(win.clone()) {
                    let st = if used >= 100.0 {
                        "reached"
                    } else if used >= 90.0 {
                        "warning"
                    } else {
                        "ok"
                    };
                    let mut wl = wire_limit(win, lbl, st, used, resets, now);
                    wl.models = models.clone();
                    limits.push(wl);
                }
            } else if let Some(amt) = f_at(b, "remaining_amount").filter(|&v| v >= 0.0) {
                let bn = s_at(b, "name").map(str::trim).unwrap_or("");
                let raw_l = if !bn.is_empty()
                    && !matches!(
                        bn.to_ascii_lowercase().as_str(),
                        "remaining" | "balance" | "limit" | "quota" | "available" | "usage"
                    ) {
                    bn
                } else {
                    name
                };
                if let Some(label) = safe_display_label(raw_l, 60) {
                    balances.push(WirePlanBalance {
                        label,
                        amount: amt,
                        currency: "credits".into(),
                    });
                }
            }
        }
    }
    CliProbeResult::Authenticated {
        limits,
        balances,
        tier: None,
        email_hash: None,
    }
}

// ---------------------------------------------------------------------------
// Bounded subprocess guard with OS tree cleanup
// ---------------------------------------------------------------------------

struct GuardedChild {
    child: Child,
    #[cfg(windows)]
    job: Option<crate::pty::windows_job::WindowsJobGroup>,
    reaped: bool,
}
impl GuardedChild {
    fn spawn(
        prog: &Path,
        args: &[String],
        cwd: &Path,
        env: &Environment,
        stdin: Stdio,
        stderr: Stdio,
    ) -> io::Result<Self> {
        let mut cmd = Command::new(prog);
        cmd.args(args)
            .current_dir(cwd)
            .stdin(stdin)
            .stdout(Stdio::piped())
            .stderr(stderr);
        apply_environment(&mut cmd, env);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.env("NoDefaultCurrentDirectoryInExePath", "1")
                .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // SAFETY: `setpgid(0, 0)` is async-signal-safe and isolates child process group.
            unsafe {
                cmd.pre_exec(|| {
                    if libc::setpgid(0, 0) != 0 {
                        Err(io::Error::last_os_error())
                    } else {
                        Ok(())
                    }
                });
            }
        }
        let mut child = cmd.spawn()?;
        #[cfg(windows)]
        let (job, reaped) = {
            use std::os::windows::io::AsRawHandle;
            let j = crate::pty::windows_job::WindowsJobGroup::create().inspect_err(|_| {
                let _ = child.kill();
                let _ = child.wait();
            })?;
            match j.assign_process(child.as_raw_handle()) {
                Ok(()) => (Some(j), false),
                Err(_) if matches!(child.try_wait(), Ok(Some(_))) => (None, true),
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(io::Error::other("job assign"));
                }
            }
        };
        #[cfg(not(windows))]
        let reaped = false;
        Ok(Self {
            child,
            #[cfg(windows)]
            job,
            reaped,
        })
    }
    fn wait_until(&mut self, dl: Instant) -> bool {
        while !self.reaped {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                self.reaped = true;
                return true;
            }
            let rem = dl.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return false;
            }
            thread::sleep(rem.min(Duration::from_millis(10)));
        }
        true
    }
    fn terminate(&mut self) {
        #[cfg(windows)]
        if let Some(j) = &self.job {
            let _ = j.terminate();
        }
        #[cfg(unix)]
        if let Ok(pgid) = i32::try_from(self.child.id())
            && pgid > 0
        {
            // SAFETY: Child was placed into its own process group (`pgid == pid`).
            unsafe {
                libc::kill(-pgid, libc::SIGKILL);
            }
        }
        if !self.reaped {
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.reaped = true;
        }
    }
}
impl Drop for GuardedChild {
    fn drop(&mut self) {
        if !self.reaped {
            self.terminate();
        }
    }
}

fn read_bounded_line<R: BufRead>(r: &mut R, max: usize) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let buf = match r.fill_buf() {
            Ok(b) => b,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return None,
        };
        if buf.is_empty() {
            return (!out.is_empty()).then_some(out);
        }
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            if out.len().saturating_add(pos + 1) > max {
                return None;
            }
            out.extend_from_slice(&buf[..pos]);
            if out.last() == Some(&b'\r') {
                out.pop();
            }
            r.consume(pos + 1);
            return Some(out);
        }
        let n = buf.len();
        if out.len().saturating_add(n) > max {
            return None;
        }
        out.extend_from_slice(buf);
        r.consume(n);
    }
}

fn run_bounded_cli(
    prog: &Path,
    args: &[String],
    cwd: &Path,
    env: &Environment,
    dl: Instant,
) -> io::Result<(String, String)> {
    let mut child = GuardedChild::spawn(prog, args, cwd, env, Stdio::null(), Stdio::piped())?;
    let (so, se) = (
        child
            .child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("stdout"))?,
        child
            .child
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("stderr"))?,
    );
    let drain = |r: Box<dyn Read + Send>| -> io::Result<Vec<u8>> {
        let mut b = Vec::new();
        r.take((MAX_CLI_BYTES + 1) as u64).read_to_end(&mut b)?;
        b.truncate(MAX_CLI_BYTES);
        Ok(b)
    };
    let (ho, he) = (
        thread::spawn(move || drain(Box::new(so))),
        thread::spawn(move || drain(Box::new(se))),
    );
    if !child.wait_until(dl) {
        child.terminate();
        let _ = ho.join();
        let _ = he.join();
        return Err(io::Error::new(ErrorKind::TimedOut, "timeout"));
    }
    Ok((
        String::from_utf8_lossy(&ho.join().map_err(|_| io::Error::other("join"))??).into_owned(),
        String::from_utf8_lossy(&he.join().map_err(|_| io::Error::other("join"))??).into_owned(),
    ))
}

// ---------------------------------------------------------------------------
// Profile state readers & small helpers
// ---------------------------------------------------------------------------

fn read_agent_provider_flags(
    profile: &Path,
) -> Result<HashMap<String, (bool, bool)>, &'static str> {
    let Some(root) = read_state_json(profile, "agent-providers.json")? else {
        return Ok(HashMap::new());
    };
    if root.get("version").and_then(Value::as_u64) != Some(1) {
        return Err("request_failed");
    }
    Ok(root
        .get("agents")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(id, v)| {
            (
                id.clone(),
                (
                    b_at(v, "officialDisabled"),
                    v.get("bindings")
                        .and_then(Value::as_array)
                        .is_some_and(|a| !a.is_empty()),
                ),
            )
        })
        .collect())
}

fn read_agents_state(
    profile: &Path,
) -> Result<(HashSet<String>, HashMap<String, String>), &'static str> {
    let Some(root) = read_state_json(profile, "agents.json")? else {
        return Ok((HashSet::new(), HashMap::new()));
    };
    if root.get("version").and_then(Value::as_u64) != Some(1) {
        return Err("request_failed");
    }
    let agents = root
        .get("agents")
        .and_then(Value::as_object)
        .ok_or("request_failed")?;
    let (mut req, mut hashes) = (HashSet::new(), HashMap::new());
    for (id, v) in agents.iter().filter(|(id, _)| is_real_agent(id)) {
        if s_at(v, "signIn") == Some("required") {
            req.insert(id.clone());
        }
        if let Some(a) = v.get("account")
            && s_at(a, "kind") == Some("account")
            && let Some(h) =
                s_at(a, "email").and_then(|e| quota_account_identity_hash(harness_of(id), e))
        {
            hashes.insert(id.clone(), h);
        }
    }
    Ok((req, hashes))
}

fn wire_limit(
    window: String,
    label: String,
    state: &str,
    used_percent: f64,
    resets_at: Option<i64>,
    observed_at: i64,
) -> WirePlanLimit {
    let scoped = |rest: &str| {
        safe_display_label(
            &label
                .split_once(" \u{00b7} ")
                .map(|(_, r)| r.to_owned())
                .unwrap_or_else(|| rest.replace('_', " ")),
            80,
        )
    };
    let (kind, scope) = match window.as_str() {
        "five_hour" | "rolling" => (Some("five_hour".into()), None),
        "seven_day" | "weekly" => (Some("seven_day".into()), None),
        "monthly" => (Some("monthly".into()), None),
        "annual" => (Some("annual".into()), None),
        w if w.starts_with("five_hour_") => (Some("five_hour".into()), scoped(&w[10..])),
        w if w.starts_with("seven_day_") => (Some("seven_day".into()), scoped(&w[10..])),
        _ => (None, None),
    };
    WirePlanLimit {
        window,
        label,
        state: state.into(),
        used_percent,
        resets_at,
        observed_at,
        pool: None,
        amount: None,
        models: Vec::new(),
        extra_usage: false,
        kind,
        count: None,
        scope,
    }
}

fn apply_pools(mut limits: Vec<WirePlanLimit>) -> Vec<WirePlanLimit> {
    if limits.len() < 2 {
        return limits;
    }
    let (mut has_5h, mut keys, mut titles) =
        (false, HashSet::new(), Vec::with_capacity(limits.len()));
    for l in &limits {
        if l.window.starts_with("five_hour_") {
            has_5h = true;
        } else if !l.window.starts_with("seven_day_") {
            return limits;
        }
        let words: Vec<&str> = l
            .scope
            .as_deref()
            .unwrap_or(&l.label)
            .split_whitespace()
            .collect();
        if words.is_empty() {
            return limits;
        }
        let base = if words.len() > 1
            && words.last().is_some_and(|w| {
                w.eq_ignore_ascii_case("model") || w.eq_ignore_ascii_case("models")
            }) {
            &words[..words.len() - 1]
        } else {
            &words[..]
        };
        let title = base
            .iter()
            .map(|&w| {
                if w.eq_ignore_ascii_case("and") {
                    "&"
                } else {
                    w
                }
            })
            .collect::<Vec<_>>()
            .join(" ");
        keys.insert(title.to_ascii_lowercase());
        titles.push(title);
    }
    if has_5h && keys.len() >= 2 {
        for (l, t) in limits.iter_mut().zip(titles) {
            l.pool = Some(t);
        }
    }
    limits
}

fn window_sort_rank(w: &str) -> u8 {
    match w {
        "five_hour" | "rolling" => 0,
        "seven_day" | "weekly" => 1,
        s if s.starts_with("five_hour_") => 2,
        s if s.starts_with("seven_day_") => 3,
        "monthly" => 4,
        "annual" => 5,
        _ => 6,
    }
}

fn chat_gpt_plan_label(plan: Option<&str>) -> String {
    match plan
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        None | Some("unknown") => "ChatGPT".into(),
        Some("free") => "ChatGPT Free".into(),
        Some("go") => "ChatGPT Go".into(),
        Some("plus") => "ChatGPT Plus".into(),
        Some("pro") => "ChatGPT Pro 200".into(),
        Some("prolite") => "ChatGPT Pro 100".into(),
        Some("promax") => "ChatGPT Pro 500".into(),
        Some("team" | "self_serve_business_usage_based") => "ChatGPT Business".into(),
        Some("business" | "enterprise" | "ent26") => "ChatGPT Enterprise".into(),
        Some("edu") => "ChatGPT Edu".into(),
        Some(other) => format!("ChatGPT {}", other.replace('_', " ")),
    }
}

fn slugify(text: &str) -> String {
    let (mut out, mut us) = (String::new(), false);
    for ch in text.to_ascii_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            us = false;
        } else if !us && !out.is_empty() {
            out.push('_');
            us = true;
        }
    }
    out.trim_end_matches('_').to_owned()
}
fn opt_pos_i64(val: Option<&Value>) -> Option<i64> {
    let n = val?.as_f64()?;
    (n.is_finite() && n > 0.0 && n <= 9_007_199_254_740_991.0).then_some(n.trunc() as i64)
}
fn version_lt(a: &str, b: &str) -> bool {
    let p = |s: &str| {
        let mut it = s.split('-').next().unwrap_or(s).split('.');
        (
            it.next().and_then(|x| x.parse::<u64>().ok()).unwrap_or(0),
            it.next().and_then(|x| x.parse::<u64>().ok()).unwrap_or(0),
            it.next().and_then(|x| x.parse::<u64>().ok()).unwrap_or(0),
        )
    };
    p(a) < p(b)
}

// ---------------------------------------------------------------------------
// Focused behavioral tests (synthetic local fixtures only, no real creds/CLIs)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(1);

    struct TestProfile {
        path: PathBuf,
    }
    impl TestProfile {
        fn new(label: &str) -> Self {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "kettu-usage-live-{label}-{}-{n}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(path.join("state")).expect("create profile state dir");
            Self { path }
        }
        fn path(&self) -> &Path {
            &self.path
        }
        fn write_json(&self, rel: &str, val: &Value) {
            let p = self.path.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent).expect("create parent");
            }
            fs::write(p, serde_json::to_string_pretty(val).unwrap()).expect("write json");
        }
    }
    impl Drop for TestProfile {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    struct TestXorCipher {
        key: u8,
        avail: bool,
    }
    impl CredentialCipher for TestXorCipher {
        fn available(&self) -> bool {
            self.avail
        }
        fn encrypt(&self, pt: &[u8]) -> Result<Vec<u8>, &'static str> {
            if !self.avail {
                return Err("operation_restricted");
            }
            Ok(pt.iter().map(|b| b ^ self.key).collect())
        }
        fn decrypt(&self, ct: &[u8]) -> Result<Vec<u8>, &'static str> {
            if !self.avail {
                return Err("operation_restricted");
            }
            Ok(ct.iter().map(|b| b ^ self.key).collect())
        }
    }

    fn spawn_http_server(
        responses: Vec<(u16, String, Vec<(&'static str, &'static str)>)>,
    ) -> (
        String,
        Arc<AtomicUsize>,
        Arc<Mutex<Vec<String>>>,
        thread::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let seen_reqs = Arc::new(Mutex::new(Vec::new()));
        let (hits_c, reqs_c) = (Arc::clone(&hits), Arc::clone(&seen_reqs));
        let handle = thread::spawn(move || {
            for (status, body, extra_headers) in responses {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut req_buf = [0u8; 4096];
                let n = stream.read(&mut req_buf).unwrap_or(0);
                reqs_c
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&req_buf[..n]).into_owned());
                hits_c.fetch_add(1, Ordering::SeqCst);
                let reason = match status {
                    200 => "OK",
                    302 => "Found",
                    500 => "Internal Server Error",
                    _ => "Error",
                };
                let mut head = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                    body.len()
                );
                for (k, v) in extra_headers {
                    head.push_str(&format!("{k}: {v}\r\n"));
                }
                head.push_str("\r\n");
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body.as_bytes());
                let _ = stream.flush();
            }
        });
        (
            format!("http://127.0.0.1:{}", addr.port()),
            hits,
            seen_reqs,
            handle,
        )
    }

    fn write_encrypted_market_keys(
        profile: &TestProfile,
        cipher: &dyn CredentialCipher,
        provider_keys: Value,
        addresses: Value,
    ) {
        let contents = json!({ "values": {}, "oauth": {}, "agentEnv": {}, "providerKeys": provider_keys, "providerKeyAddresses": addresses });
        let sealed = B64.encode(
            cipher
                .encrypt(&serde_json::to_vec(&contents).unwrap())
                .unwrap(),
        );
        profile.write_json(
            "market-keys.json",
            &json!({ "version": 3, "encrypted": true, "contents": sealed }),
        );
    }

    #[test]
    fn provider_secret_debug_never_leaks_secret_value() {
        let raw_secret = "sk-synthetic-secret-do-not-leak-999999";
        let sec = ScopedSecret {
            key: ProviderSecret::from_string(raw_secret.to_owned()),
            addresses: Some(vec!["http://127.0.0.1:9999/v1".to_owned()]),
        };
        assert!(!format!("{sec:?}").contains(raw_secret));
        assert!(!format!("{:?}", sec.key).contains(raw_secret));
        assert!(format!("{:?}", sec.key).contains("<redacted>"));
    }

    #[test]
    fn external_quota_refresh_vault_reconcile_throttle_and_last_good_fallback() {
        let profile = TestProfile::new("ext-http");
        let cipher = TestXorCipher {
            key: 0x5a,
            avail: true,
        };
        let now = 1_800_000_000_000i64;
        let synthetic_token = "sk-synthetic-relay-token-0123456789";

        let ok_body = json!({
            "version": 1, "nextRefreshSeconds": 120,
            "cards": [
                {
                    "id": "acct-codex", "title": "Relay Codex", "brand": "codex", "tier": "Plus",
                    "accountEmail": "alice@synthetic.invalid", "observedAt": now + 5_000,
                    "limits": [{ "window": "five_hour", "label": "5-hour", "usedPercent": 42.5, "resetsAt": now + 3_600_000, "state": "ok" }],
                    "route": { "active": true }
                },
                {
                    "id": "pool-summary", "title": "Shared Pool", "brand": "claude", "pooled": { "count": 4 }, "observedAt": now,
                    "limits": [{ "window": "five_hour", "label": "5-hour", "usedPercent": 15.0, "state": "ok" }]
                },
                {
                    "id": "standby-1", "title": "Standby Account", "brand": "claude", "observedAt": now,
                    "limits": [{ "window": "five_hour", "label": "5-hour", "usedPercent": 98.0, "state": "warning" }]
                }
            ]
        }).to_string();

        let (base_url, hits, seen_reqs, srv) = spawn_http_server(vec![
            (200, ok_body, vec![]),
            (500, r#"{"error":"upstream down"}"#.to_owned(), vec![]),
        ]);

        profile.write_json("state/providers.json", &json!({
            "version": 1,
            "providers": [{
                "id": "relay-1", "name": "Local Relay", "endpoints": { "responses": format!("{base_url}/v1") },
                "authKind": "bearer", "headers": { "X-Custom": "1" }, "quotaSpec": { "mode": "auto" }
            }]
        }));
        profile.write_json("state/agents.json", &json!({
            "version": 1,
            "agents": {
                "codex": {
                    "account": { "kind": "account", "label": "ChatGPT Plus", "email": "alice@synthetic.invalid" },
                    "limits": [{ "window": "five_hour", "label": "5-hour", "state": "ok", "usedPercent": 10.0, "resetsAt": now + 3_600_000, "observedAt": now }]
                }
            }
        }));
        write_encrypted_market_keys(
            &profile,
            &cipher,
            json!({ "relay-1": synthetic_token }),
            json!({ "relay-1": [format!("{base_url}/v1")] }),
        );
        let settings = json!({ "version": 1, "agents": { "codex": { "enabled": true } } });

        let reply = refresh_external_quotas_with(
            profile.path(),
            &settings,
            Some("provider:relay-1"),
            false,
            now,
            &cipher,
        )
        .expect("refresh");
        assert_eq!(reply["action"], "externalQuotas");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert!(!reply.to_string().contains(synthetic_token));
        assert!(!reply.to_string().contains("alice@synthetic.invalid"));
        assert_eq!(reply["limits"][0]["limits"][0]["usedPercent"], 42.5);
        assert_eq!(reply["limits"][0]["mergedExternalCount"], 1);
        assert_eq!(reply["externalQuotas"]["groups"][0]["mergedCount"], 1);
        let ext_cards = reply["externalQuotas"]["groups"][0]["cards"]
            .as_array()
            .unwrap();
        assert_eq!(ext_cards.len(), 2);
        assert_eq!(
            ext_cards.iter().find(|c| c["id"] == "standby-1").unwrap()["skipInRing"],
            true
        );
        assert!(seen_reqs.lock().unwrap()[0].starts_with("GET /v1/kettu/quotas HTTP/1.1"));

        let _ = refresh_external_quotas_with(
            profile.path(),
            &settings,
            Some("provider:relay-1"),
            false,
            now + 30_000,
            &cipher,
        )
        .expect("throttled");
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        let failed = refresh_external_quotas_with(
            profile.path(),
            &settings,
            Some("provider:relay-1"),
            true,
            now + 31_000,
            &cipher,
        )
        .expect("fallback");
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        assert_eq!(
            failed["externalQuotas"]["groups"][0]["source"]["state"],
            "error"
        );
        assert_eq!(
            failed["externalQuotas"]["groups"][0]["source"]["hasError"],
            true
        );
        assert_eq!(
            failed["externalQuotas"]["groups"][0]["cards"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert!(!profile.path().join("settings.json").exists());
        srv.join().unwrap();
    }

    #[test]
    fn unconfirmed_key_never_transmits_and_redirect_is_rejected() {
        let profile = TestProfile::new("ext-security");
        let cipher = TestXorCipher {
            key: 0x33,
            avail: true,
        };
        let now = 1_800_000_000_000i64;
        let (base_url, hits, _, srv) = spawn_http_server(vec![(
            302,
            String::new(),
            vec![("Location", "http://127.0.0.1:1/evil")],
        )]);
        profile.write_json("state/providers.json", &json!({
            "version": 1,
            "providers": [{
                "id": "relay-sec", "name": "Secured Relay", "endpoints": { "chat": format!("{base_url}/v1") },
                "authKind": "x-api-key", "headers": {}, "quotaSpec": { "mode": "kettu-v1", "url": format!("{base_url}/custom/quotas") }
            }]
        }));
        write_encrypted_market_keys(
            &profile,
            &cipher,
            json!({ "relay-sec": "sk-never-send" }),
            json!({ "relay-sec": ["https://old.invalid/v1"] }),
        );
        let settings = json!({ "version": 1 });

        let unconfirmed = refresh_external_quotas_with(
            profile.path(),
            &settings,
            Some("provider:relay-sec"),
            true,
            now,
            &cipher,
        )
        .expect("held");
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        assert_eq!(
            unconfirmed["externalQuotas"]["groups"][0]["source"]["hasError"],
            true
        );

        write_encrypted_market_keys(
            &profile,
            &cipher,
            json!({ "relay-sec": "sk-confirmed" }),
            json!({ "relay-sec": [format!("{base_url}/v1")] }),
        );
        let redir = refresh_external_quotas_with(
            profile.path(),
            &settings,
            Some("provider:relay-sec"),
            true,
            now + 1_000,
            &cipher,
        )
        .expect("redir");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(
            redir["externalQuotas"]["groups"][0]["source"]["state"],
            "error"
        );
        assert_eq!(
            redir["externalQuotas"]["groups"][0]["cards"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        srv.join().unwrap();
    }

    #[test]
    fn delegation_before_side_effects_for_unsupported_providers_proxies_and_vault() {
        let profile = TestProfile::new("delegate");
        let now = 1_800_000_000_000i64;
        let cipher_off = TestXorCipher {
            key: 0x11,
            avail: false,
        };
        let cipher_on = TestXorCipher {
            key: 0x11,
            avail: true,
        };

        assert_eq!(
            refresh_external_quotas_with(
                profile.path(),
                &json!({ "version": 1 }),
                Some("provider:missing"),
                true,
                now,
                &cipher_on
            ),
            Err("not_found")
        );
        profile.write_json("state/providers.json", &json!({
            "version": 1,
            "providers": [{ "id": "p1", "name": "P1", "endpoints": { "chat": "http://127.0.0.1:1/v1" }, "authKind": "bearer", "headers": {}, "quotaSpec": { "mode": "auto" } }]
        }));
        write_encrypted_market_keys(
            &profile,
            &cipher_on,
            json!({ "p1": "sk-encrypted" }),
            json!({}),
        );
        assert_eq!(
            refresh_external_quotas_with(
                profile.path(),
                &json!({ "version": 1 }),
                Some("provider:p1"),
                true,
                now,
                &cipher_off
            ),
            Err("operation_restricted")
        );
        assert_eq!(
            refresh_external_quotas_with(
                profile.path(),
                &json!({ "version": 1, "proxy": { "mode": "custom", "url": "socks5://127.0.0.1:1080" } }),
                Some("provider:p1"),
                true,
                now,
                &cipher_on
            ),
            Err("unsupported_op")
        );
        let with_http_proxy = refresh_external_quotas_with(
            profile.path(),
            &json!({ "version": 1, "proxy": { "mode": "custom", "url": "http://127.0.0.1:8080" } }),
            Some("provider:p1"),
            true,
            now,
            &cipher_on,
        )
        .expect("custom http proxy runs natively");
        assert_eq!(with_http_proxy["action"], "externalQuotas");

        let called = Arc::new(AtomicUsize::new(0));
        let called_c = Arc::clone(&called);
        let stub = move |_id: &str, _h: &str, _t: i64| -> CliProbeResult {
            called_c.fetch_add(1, Ordering::SeqCst);
            CliProbeResult::NoPlanLimits
        };
        let settings = json!({ "version": 1, "agents": { "codex": { "enabled": true }, "claude-code": { "enabled": true } } });
        assert_eq!(
            refresh_limits_with(
                profile.path(),
                &settings,
                Some("claude-code"),
                now,
                &cipher_on,
                Some(&stub)
            ),
            Err("unsupported_op")
        );
        assert_eq!(
            refresh_limits_with(
                profile.path(),
                &settings,
                Some("gemini"),
                now,
                &cipher_on,
                Some(&stub)
            ),
            Err("not_found")
        );
        assert_eq!(called.load(Ordering::SeqCst), 0);

        // Full refresh probes supported CLIs and skips unsupported harnesses cleanly.
        let all_reply = refresh_limits_with(
            profile.path(),
            &settings,
            None,
            now,
            &cipher_on,
            Some(&stub),
        )
        .expect("all refresh succeeds for supported CLIs");
        assert_eq!(all_reply.response["action"], "limits");
        assert_eq!(called.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn cli_limits_refresh_respects_permission_flags_and_updates_cached_overlay() {
        let profile = TestProfile::new("cli-refresh");
        let cipher = TestXorCipher {
            key: 0x22,
            avail: true,
        };
        let now = 1_800_000_000_000i64;
        let settings = json!({ "version": 1, "agents": { "codex": { "enabled": true, "name": "My Codex" }, "antigravity": { "enabled": true } } });
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_c = Arc::clone(&calls);
        let stub = move |id: &str, _h: &str, t: i64| -> CliProbeResult {
            calls_c.fetch_add(1, Ordering::SeqCst);
            if id == "codex" {
                CliProbeResult::Authenticated {
                    limits: vec![wire_limit(
                        "five_hour".into(),
                        "5-hour".into(),
                        "ok",
                        35.0,
                        Some(t + 1_800_000),
                        t,
                    )],
                    balances: vec![WirePlanBalance {
                        label: "Balance".into(),
                        amount: 12.5,
                        currency: "USD".into(),
                    }],
                    tier: Some("ChatGPT Plus".into()),
                    email_hash: quota_account_identity_hash("codex", "dev@synthetic.invalid"),
                }
            } else {
                CliProbeResult::SignedOut
            }
        };

        let reply = refresh_limits_with(profile.path(), &settings, None, now, &cipher, Some(&stub))
            .expect("cli refresh")
            .response;
        assert_eq!(reply["action"], "limits");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(reply["limits"].as_array().unwrap().len(), 1);
        assert_eq!(reply["limits"][0]["id"], "codex");
        assert_eq!(reply["limits"][0]["tier"], "ChatGPT Plus");
        assert_eq!(reply["limits"][0]["limits"][0]["usedPercent"], 35.0);

        let cached = super::super::service_with(
            profile.path(),
            &settings,
            &json!({ "action": "limits", "refresh": false }),
            now + 5_000,
            &|_| Ok(time::UtcOffset::UTC),
        )
        .expect("cached");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(cached["limits"][0]["id"], "codex");
        let failed = refresh_limits_with(
            profile.path(),
            &settings,
            None,
            now + 6_000,
            &cipher,
            Some(&|_, _, _| CliProbeResult::TransientFailure),
        )
        .unwrap();
        assert_eq!(failed.response["refreshFailed"], true);
        assert_eq!(failed.response["limits"], cached["limits"]);
        assert!(failed.readings.is_empty());
    }

    #[test]
    fn refreshed_official_limits_pause_dispatch_until_confirmed_clear() {
        use crate::desktop::schedules;
        let profile = TestProfile::new("cli-schedule");
        let now = 1_800_000_000_000i64;
        let settings = json!({"version":1,"agents":{"codex":{"enabled":true}}});
        profile.write_json("settings.json", &settings);
        profile.write_json(
            "state/routines.json",
            &json!({"version":1,"routines":[{
                "id":"r-400000000001","agentId":"codex","name":"Check","prompt":"Check",
                "projectPath":null,"options":[],"scope":{"level":"read","web":false},
                "timeLimitMinutes":15,"keptRunSessions":10,"enabled":true,
                "trigger":{"kind":"schedule","schedule":{"kind":"every","minutes":15,"from":now}},
                "checkedThrough":now-60_000,"createdAt":now-60_000,"updatedAt":now-60_000
            }]}),
        );
        let cipher = TestXorCipher {
            key: 0x22,
            avail: true,
        };
        let refresh = |at, probe: CliProbeFn<'_>| {
            let mut events = Vec::new();
            refresh_limits_with(profile.path(), &settings, None, at, &cipher, Some(probe))
                .unwrap()
                .apply(profile.path(), at, |tick| {
                    events.extend(tick.pause_events);
                    Ok(())
                })
                .unwrap();
            events
        };
        let began = refresh(now - 1, &|_, _, t| CliProbeResult::Authenticated {
            limits: vec![wire_limit(
                "five_hour".into(),
                "5-hour".into(),
                "warning",
                95.0,
                Some(now + 1_800_000),
                t,
            )],
            balances: Vec::new(),
            tier: None,
            email_hash: None,
        });
        assert_eq!(began[0].change, schedules::PauseChange::Began);
        assert!(refresh(now, &|_, _, _| CliProbeResult::TransientFailure).is_empty());
        let tick = schedules::dispatch_broker_routines(profile.path(), now).unwrap();
        assert!(tick.dispatches.is_empty());
        assert_eq!(schedules::active_pauses(profile.path()).len(), 1);
        let lifted = refresh(now + 1, &|_, _, _| CliProbeResult::SignedOut);
        assert_eq!(lifted[0].change, schedules::PauseChange::Lifted);
        assert!(schedules::active_pauses(profile.path()).is_empty());
        let next = schedules::dispatch_broker_routines(profile.path(), now + 900_000).unwrap();
        assert_eq!(next.dispatches.len(), 1);
        schedules::clear_runtime_state(profile.path());
    }

    #[test]
    fn quota_probe_preserves_the_config_dir_and_executable_prefix() {
        let args = ["shim.js", "acp", "--gemini-dir", "isolated"].map(str::to_owned);
        assert_eq!(
            quota_args("antigravity", args.to_vec()).unwrap(),
            ["shim.js", "usage", "--json", "--gemini-dir", "isolated"]
        );
        assert_eq!(quota_args("antigravity", Vec::new()), None);
    }

    #[test]
    fn subprocess_codex_and_agy_probes_parse_live_replies_and_enforce_deadlines() {
        let profile = TestProfile::new("subproc");
        let now = 1_800_000_000_000i64;
        let exe = std::env::current_exe().expect("test binary");
        let args = vec![
            "--exact".into(),
            "desktop::usage::query::live::tests::stub_quota_cli_helper".into(),
            "--ignored".into(),
            "--nocapture".into(),
        ];

        match probe_codex_limits(
            &exe,
            &args,
            profile.path(),
            &Environment::from([("KETTU_USAGE_LIVE_STUB".into(), Some("codex_ok".into()))]),
            now,
            Instant::now() + Duration::from_secs(5),
        ) {
            CliProbeResult::Authenticated {
                limits,
                balances,
                tier,
                email_hash,
            } => {
                assert_eq!(tier.as_deref(), Some("ChatGPT Pro 200"));
                assert!(email_hash.is_some());
                assert_eq!(limits.len(), 2);
                assert!(limits[0].extra_usage);
                assert_eq!(balances[0].currency, "USD");
            }
            other => panic!("expected Authenticated, got {other:?}"),
        }
        assert!(matches!(
            probe_codex_limits(
                &exe,
                &args,
                profile.path(),
                &Environment::from([(
                    "KETTU_USAGE_LIVE_STUB".into(),
                    Some("codex_signed_out".into())
                )]),
                now,
                Instant::now() + Duration::from_secs(5)
            ),
            CliProbeResult::SignedOut
        ));

        // The test harness writes its own progress to stdout. This command
        // needs an entire stdout stream containing exactly one JSON value.
        #[cfg(windows)]
        let (echo, echo_args) = (
            std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
                .join("System32/WindowsPowerShell/v1.0/powershell.exe"),
            vec![
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-Command".into(),
                "[Console]::Out.WriteLine($env:KETTU_USAGE_LIVE_STUB)".into(),
            ],
        );
        #[cfg(not(windows))]
        let (echo, echo_args) = (
            std::path::PathBuf::from("/bin/sh"),
            vec![
                "-c".into(),
                r#"printf '%s\n' "$KETTU_USAGE_LIVE_STUB""#.into(),
            ],
        );
        let usage = json!({
            "status": "SUCCESS",
            "command": { "name": "usage", "data": { "groups": [
                { "name": "Gemini", "description": "Models within this group: gemini-3-pro", "buckets": [{ "window": "5h", "remaining_fraction": 0.75, "reset_time": "2026-12-31T20:00:00Z" }] },
                { "name": "Claude and GPT Models", "buckets": [{ "window": "5h", "remaining_fraction": 0.5, "reset_time": "2026-12-31T20:00:00Z" }, { "name": "AI Credits", "remaining_amount": 500 }] }
            ] } }
        });
        match probe_agy_limits(
            &echo,
            &echo_args,
            profile.path(),
            &Environment::from([("KETTU_USAGE_LIVE_STUB".into(), Some(usage.to_string()))]),
            now,
            Instant::now() + Duration::from_secs(5),
        ) {
            CliProbeResult::Authenticated {
                limits, balances, ..
            } => {
                let pooled = apply_pools(limits);
                assert_eq!(pooled[0].pool.as_deref(), Some("Gemini"));
                assert_eq!(pooled[0].used_percent, 25.0);
                assert_eq!(pooled[0].models, vec!["gemini-3-pro"]);
                assert_eq!(pooled[1].pool.as_deref(), Some("Claude & GPT"));
                assert_eq!(balances[0].amount, 500.0);
            }
            other => panic!("expected Authenticated, got {other:?}"),
        }
        assert!(matches!(
            probe_agy_limits(
                &echo,
                &echo_args,
                profile.path(),
                &Environment::from([(
                    "KETTU_USAGE_LIVE_STUB".into(),
                    Some("Authentication required. Please sign in to view account usage.".into())
                )]),
                now,
                Instant::now() + Duration::from_secs(5)
            ),
            CliProbeResult::SignedOut
        ));

        let started = Instant::now();
        assert!(matches!(
            probe_codex_limits(
                &exe,
                &args,
                profile.path(),
                &Environment::from([("KETTU_USAGE_LIVE_STUB".into(), Some("hang".into()))]),
                now,
                Instant::now() + Duration::from_millis(250)
            ),
            CliProbeResult::TransientFailure
        ));
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    #[ignore]
    fn stub_quota_cli_helper() {
        let Ok(mode) = std::env::var("KETTU_USAGE_LIVE_STUB") else {
            return;
        };
        if mode == "hang" {
            thread::sleep(Duration::from_secs(30));
            return;
        }
        let mut reader = BufReader::new(io::stdin().lock());
        let mut line = String::new();
        while reader.read_line(&mut line).unwrap_or(0) > 0 {
            let Ok(msg) = serde_json::from_str::<Value>(line.trim()) else {
                line.clear();
                continue;
            };
            let (method, id) = (
                msg.get("method").and_then(Value::as_str).unwrap_or(""),
                msg.get("id").cloned(),
            );
            let send = |v: Value| {
                println!("{v}");
                let _ = io::stdout().flush();
            };
            match (mode.as_str(), method) {
                (_, "initialize") => send(
                    json!({ "id": id, "result": { "userAgent": "codex-cli/0.175.0 (windows)" } }),
                ),
                ("codex_signed_out", "account/read") => send(
                    json!({ "id": id, "result": { "requiresOpenaiAuth": true, "account": null } }),
                ),
                ("codex_ok", "account/read") => send(
                    json!({ "id": id, "result": { "requiresOpenaiAuth": true, "account": { "type": "chatgpt", "planType": "pro", "email": "pro@synthetic.invalid" } } }),
                ),
                ("codex_ok", "account/rateLimits/read") => send(
                    json!({ "id": id, "result": { "ordinaryUsageAllowed": true, "rateLimits": { "limitId": "codex", "allowed": true, "primary": { "usedPercent": 100.0, "windowDurationMins": 300, "resetsAt": 1800003600 }, "secondary": { "usedPercent": 20.0, "windowDurationMins": 10080, "resetsAt": 1800500000 }, "credits": { "hasCredits": true, "unlimited": false, "balance": "$25.00" } } } }),
                ),
                _ => {}
            }
            line.clear();
        }
    }
}
