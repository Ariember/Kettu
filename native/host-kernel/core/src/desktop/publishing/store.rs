//! Store format (`published-artifacts.json` v1/v2/v3), strict validation,
//! DPAPI token sealing, and wire projection helpers for artifact publishing.
//!
//! Mirrors `src/host-services/sharing/store.ts`, `src/shared/sharing.ts`, and
//! `native/desktop/preview/live-artifact-sharing.ts`.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::desktop::account::store::{
    MAX_SAFE_INTEGER, OPERATION_RESTRICTED, REQUEST_FAILED, check_profile_dir, check_store_file,
    json_safe_u64, read_checked_file, sha256_hex, write_file_atomic,
};
use crate::desktop::account::vault::{CredentialCipher, SecretBytes};

pub const STORE_FILE_NAME: &str = "published-artifacts.json";
pub const STORE_VERSION: u64 = 3;

const MAX_STORE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_PUBLISHED: usize = 10_000;
const MAX_DECLINED: usize = 10_000;
const MAX_PENDING_CLEANUPS: usize = 10_000;
const MAX_UNANSWERED: usize = 1_000;
const MAX_PAGES_BEFORE: usize = 100_000;
const MAX_TOKEN_CHARS: usize = 16_384;
const MAX_URL_CHARS: usize = 2_048;
const MAX_EMAIL_CHARS: usize = 320;
const MAX_CLOUDFLARE_TOKEN_BYTES: usize = 256;

pub const ACCESS_CODE_MIN: usize = 4;
pub const ACCESS_CODE_MAX: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SharingTarget {
    Kettu,
    Cloudflare,
}

impl SharingTarget {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Kettu => "kettu",
            Self::Cloudflare => "cloudflare",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "kettu" => Some(Self::Kettu),
            "cloudflare" => Some(Self::Cloudflare),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ShareAccess {
    Private,
    Code,
    Public,
}

impl ShareAccess {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Code => "code",
            Self::Public => "public",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "private" => Some(Self::Private),
            "code" => Some(Self::Code),
            "public" => Some(Self::Public),
            _ => None,
        }
    }

    fn rank(self) -> u8 {
        match self {
            Self::Private => 0,
            Self::Code => 1,
            Self::Public => 2,
        }
    }

    pub fn widest(a: Self, b: Self) -> Self {
        if a.rank() >= b.rank() { a } else { b }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoBlock {
    StorageFull,
    PageTooLarge,
}

impl AutoBlock {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::StorageFull => "storage_full",
            Self::PageTooLarge => "page_too_large",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SharingFailure {
    InvalidToken,
    InvalidCode,
    NoSubdomain,
    WorkerLimit,
    Network,
    NoAccount,
    SignedOut,
    OtherAccount,
    StorageFull,
    PageTooLarge,
    TakenDown,
    RateLimited,
    Encryption,
    NotFound,
    Unavailable,
    Failed,
}

impl SharingFailure {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidToken => "invalid_token",
            Self::InvalidCode => "invalid_code",
            Self::NoSubdomain => "no_subdomain",
            Self::WorkerLimit => "worker_limit",
            Self::Network => "network",
            Self::NoAccount => "no_account",
            Self::SignedOut => "signed_out",
            Self::OtherAccount => "other_account",
            Self::StorageFull => "storage_full",
            Self::PageTooLarge => "page_too_large",
            Self::TakenDown => "taken_down",
            Self::RateLimited => "rate_limited",
            Self::Encryption => "encryption",
            Self::NotFound => "not_found",
            Self::Unavailable => "unavailable",
            Self::Failed => "failed",
        }
    }

    pub fn from_kettu_code(code: &str) -> Option<Self> {
        match code {
            "invalid_code" => Some(Self::InvalidCode),
            "storage_full" => Some(Self::StorageFull),
            "page_too_large" => Some(Self::PageTooLarge),
            "taken_down" => Some(Self::TakenDown),
            "rate_limited" => Some(Self::RateLimited),
            "account_disabled" => Some(Self::SignedOut),
            "not_found" => Some(Self::NotFound),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SharingError {
    pub failure: SharingFailure,
    pub uncertain: bool,
    pub unauthorized: bool,
}

impl SharingError {
    pub fn new(failure: SharingFailure) -> Self {
        Self {
            failure,
            uncertain: false,
            unauthorized: false,
        }
    }

    pub fn uncertain(failure: SharingFailure) -> Self {
        Self {
            failure,
            uncertain: true,
            unauthorized: false,
        }
    }

    pub fn unauthorized() -> Self {
        Self {
            failure: SharingFailure::SignedOut,
            uncertain: false,
            unauthorized: true,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredAccount {
    pub account_id: String,
    pub subdomain: String,
    pub token: String,
    pub plain_text: bool,
}

impl std::fmt::Debug for StoredAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredAccount")
            .field("subdomain", &self.subdomain)
            .field("plain_text", &self.plain_text)
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublishedPage {
    pub id: String,
    pub target: SharingTarget,
    #[serde(rename = "ref")]
    pub ref_id: String,
    pub url: String,
    pub version: u64,
    pub published_at: u64,
    pub account_id: String,
    pub account_email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_account_id: Option<String>,
    pub access: ShareAccess,
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unconfirmed: Option<ShareAccess>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagrams_digest: Option<String>,
}

impl PublishedPage {
    pub fn shown_access(&self) -> ShareAccess {
        self.unconfirmed.unwrap_or(self.access)
    }

    pub fn identity(&self) -> PublishedPageRef {
        PublishedPageRef {
            id: self.id.clone(),
            target: self.target,
            account_id: self.account_id.clone(),
            ref_id: self.ref_id.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishedPageRef {
    pub id: String,
    pub target: SharingTarget,
    pub account_id: String,
    pub ref_id: String,
}

pub fn same_published_page(page: &PublishedPage, expected: &PublishedPageRef) -> bool {
    page.id == expected.id
        && page.target == expected.target
        && page.account_id == expected.account_id
        && page.ref_id == expected.ref_id
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoState {
    pub enabled: bool,
    pub confirmed: bool,
    pub chosen: bool,
    pub since: Option<u64>,
    pub account_id: Option<String>,
    pub declined: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingCleanup {
    pub target: String,
    #[serde(rename = "ref")]
    pub ref_id: String,
    pub account_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_id: Option<String>,
    pub created_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnansweredPublish {
    pub id: String,
    pub publish_id: String,
    pub account_id: String,
    pub account_email: Option<String>,
    pub version: u64,
    pub sent_at: u64,
    pub access: ShareAccess,
    pub bytes: u64,
    pub before: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unmatched: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagrams_digest: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharingFile {
    pub version: u64,
    pub account: Option<StoredAccount>,
    pub published: Vec<PublishedPage>,
    pub auto: Option<AutoState>,
    pub pending_cleanups: Vec<PendingCleanup>,
    pub unanswered: Vec<UnansweredPublish>,
}

impl Default for SharingFile {
    fn default() -> Self {
        Self {
            version: STORE_VERSION,
            account: None,
            published: Vec::new(),
            auto: None,
            pending_cleanups: Vec::new(),
            unanswered: Vec::new(),
        }
    }
}

impl SharingFile {
    pub fn to_json_value(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("version".into(), json!(STORE_VERSION));
        obj.insert(
            "account".into(),
            match &self.account {
                Some(acc) => json!({
                    "accountId": acc.account_id,
                    "subdomain": acc.subdomain,
                    "token": acc.token,
                    "plainText": acc.plain_text,
                }),
                None => Value::Null,
            },
        );
        let published: Vec<Value> = self
            .published
            .iter()
            .map(|p| {
                let mut m = Map::new();
                m.insert("id".into(), json!(p.id));
                m.insert("target".into(), json!(p.target.as_str()));
                m.insert("ref".into(), json!(p.ref_id));
                m.insert("url".into(), json!(p.url));
                m.insert("version".into(), json!(p.version));
                m.insert("publishedAt".into(), json!(p.published_at));
                m.insert("accountId".into(), json!(p.account_id));
                m.insert(
                    "accountEmail".into(),
                    match &p.account_email {
                        Some(email) => json!(email),
                        None => Value::Null,
                    },
                );
                if let Some(owner) = &p.owner_account_id {
                    m.insert("ownerAccountId".into(), json!(owner));
                }
                m.insert("access".into(), json!(p.access.as_str()));
                m.insert(
                    "code".into(),
                    match &p.code {
                        Some(code) => json!(code),
                        None => Value::Null,
                    },
                );
                if let Some(unconfirmed) = p.unconfirmed {
                    m.insert("unconfirmed".into(), json!(unconfirmed.as_str()));
                }
                if let Some(digest) = &p.diagrams_digest {
                    m.insert("diagramsDigest".into(), json!(digest));
                }
                Value::Object(m)
            })
            .collect();
        obj.insert("published".into(), Value::Array(published));
        obj.insert(
            "auto".into(),
            match &self.auto {
                Some(auto) => json!({
                    "enabled": auto.enabled,
                    "confirmed": auto.confirmed,
                    "chosen": auto.chosen,
                    "since": auto.since,
                    "accountId": auto.account_id,
                    "declined": auto.declined,
                }),
                None => Value::Null,
            },
        );
        if !self.pending_cleanups.is_empty() {
            let list: Vec<Value> = self
                .pending_cleanups
                .iter()
                .map(|c| {
                    let mut m = Map::new();
                    m.insert("target".into(), json!(c.target));
                    m.insert("ref".into(), json!(c.ref_id));
                    m.insert("accountId".into(), json!(c.account_id));
                    if let Some(art) = &c.artifact_id {
                        m.insert("artifactId".into(), json!(art));
                    }
                    m.insert("createdAt".into(), json!(c.created_at));
                    Value::Object(m)
                })
                .collect();
            obj.insert("pendingCleanups".into(), Value::Array(list));
        }
        if !self.unanswered.is_empty() {
            let list: Vec<Value> = self
                .unanswered
                .iter()
                .map(|u| {
                    let mut m = Map::new();
                    m.insert("id".into(), json!(u.id));
                    m.insert("publishId".into(), json!(u.publish_id));
                    m.insert("accountId".into(), json!(u.account_id));
                    m.insert(
                        "accountEmail".into(),
                        match &u.account_email {
                            Some(e) => json!(e),
                            None => Value::Null,
                        },
                    );
                    m.insert("version".into(), json!(u.version));
                    m.insert("sentAt".into(), json!(u.sent_at));
                    m.insert("access".into(), json!(u.access.as_str()));
                    m.insert("bytes".into(), json!(u.bytes));
                    m.insert(
                        "before".into(),
                        match &u.before {
                            Some(refs) => json!(refs),
                            None => Value::Null,
                        },
                    );
                    if u.unmatched == Some(true) {
                        m.insert("unmatched".into(), Value::Bool(true));
                    }
                    if let Some(digest) = &u.diagrams_digest {
                        m.insert("diagramsDigest".into(), json!(digest));
                    }
                    Value::Object(m)
                })
                .collect();
            obj.insert("unanswered".into(), Value::Array(list));
        }
        Value::Object(obj)
    }
}

pub fn store_file(profile: &Path) -> PathBuf {
    profile.join(STORE_FILE_NAME)
}

pub fn is_artifact_id(s: &str) -> bool {
    s.strip_prefix("art_").is_some_and(|rest| {
        rest.len() == 26
            && rest.bytes().all(|b| {
                matches!(
                    b,
                    b'0'..=b'9'
                        | b'A'..=b'H'
                        | b'J'..=b'K'
                        | b'M'..=b'N'
                        | b'P'..=b'T'
                        | b'V'..=b'Z'
                )
            })
    })
}

pub fn is_cloudflare_account_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn is_cloudflare_token(s: &str) -> bool {
    (1..=MAX_CLOUDFLARE_TOKEN_BYTES).contains(&s.len())
        && s.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

pub fn is_cloudflare_worker(s: &str) -> bool {
    s.strip_prefix("ob_").is_none()
        && s.strip_prefix("ob-").is_some_and(|rest| {
            rest.len() == 16 && rest.bytes().all(|b| matches!(b, b'a'..=b'z' | b'2'..=b'7'))
        })
}

pub fn is_kettu_page(s: &str) -> bool {
    (s.len() == 10 || s.len() == 20) && s.bytes().all(|b| matches!(b, b'a'..=b'z' | b'2'..=b'7'))
}

pub fn is_kettu_account(s: &str) -> bool {
    (1..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Strict DNS label matching `SUBDOMAIN` in `store.ts` and `LABEL` in `cloudflare.ts`.
pub fn is_dns_subdomain(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes.len() > 63 {
        return false;
    }
    let valid_edge = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    if !valid_edge(bytes[0]) || !valid_edge(bytes[bytes.len() - 1]) {
        return false;
    }
    bytes
        .iter()
        .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Wire projection subdomain filter matching `subdomain()` in `live-artifact-sharing.ts`.
pub fn wire_subdomain(raw: Option<&str>) -> Option<String> {
    let s = raw?;
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes.len() > 63 {
        return None;
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return None;
    }
    if !bytes
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return None;
    }
    Some(s.to_owned())
}

pub fn is_access_code(s: &str) -> bool {
    (ACCESS_CODE_MIN..=ACCESS_CODE_MAX).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

pub fn is_publish_id(s: &str) -> bool {
    s.len() == 36
        && s.bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'-'))
}

pub fn is_diagrams_digest(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Validates a target-provided page URL matching `pageUrl()` in `src/host-services/sharing/store.ts`.
pub fn page_url(raw: &str) -> Option<String> {
    if raw.len() > MAX_URL_CHARS {
        return None;
    }
    let parsed = Url::parse(raw).ok()?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    match parsed.scheme() {
        "https" => Some(parsed.as_str().to_owned()),
        "http" => {
            let host = parsed.host_str()?;
            let local = host == "localhost" || host.ends_with(".localhost");
            local.then(|| parsed.as_str().to_owned())
        }
        _ => None,
    }
}

/// Strict wire address projection matching `address()` in `live-artifact-sharing.ts`.
pub fn wire_address(raw: &str) -> Result<String, &'static str> {
    let value = page_url(raw).ok_or(OPERATION_RESTRICTED)?;
    let parsed = Url::parse(&value).map_err(|_| OPERATION_RESTRICTED)?;
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(OPERATION_RESTRICTED);
    }
    Ok(parsed.as_str().to_owned())
}

/// Computes the opaque page key matching `pageKey()` in `live-artifact-sharing.ts`.
pub fn page_key(
    id: &str,
    published_at: u64,
    target: SharingTarget,
    url: &str,
    version: u64,
    other_account: bool,
) -> String {
    let encoded = serde_json::to_string(&json!([
        id,
        published_at,
        target.as_str(),
        url,
        version,
        other_account
    ]))
    .unwrap_or_default();
    sha256_hex(encoded.as_bytes())
}

pub fn artifact_digest(id: &str) -> String {
    sha256_hex(id.as_bytes())
}

pub fn parse_sharing_file(raw: &Value) -> Option<SharingFile> {
    let obj = raw.as_object()?;
    let file_version = json_safe_u64(obj.get("version")?)?;
    if !matches!(file_version, 1 | 2 | 3) {
        return None;
    }
    let account_val = obj.get("account")?;
    let account = if account_val.is_null() {
        None
    } else {
        Some(parse_account(account_val)?)
    };
    let pub_arr = obj.get("published")?.as_array()?;
    if pub_arr.len() > MAX_PUBLISHED {
        return None;
    }
    let mut published = Vec::with_capacity(pub_arr.len());
    let mut ids = HashSet::with_capacity(pub_arr.len());
    for entry in pub_arr {
        let page = parse_page(entry, file_version)?;
        if !ids.insert(page.id.clone()) {
            return None;
        }
        published.push(page);
    }
    let auto = if file_version == STORE_VERSION {
        parse_auto(obj.get("auto")?)?
    } else {
        None
    };
    let mut pending_cleanups = Vec::new();
    if file_version == STORE_VERSION
        && let Some(raw_cleanups) = obj.get("pendingCleanups")
    {
        let arr = raw_cleanups.as_array()?;
        if arr.len() > MAX_PENDING_CLEANUPS {
            return None;
        }
        let published_cf: HashSet<(String, String)> = published
            .iter()
            .filter(|p| p.target == SharingTarget::Cloudflare)
            .map(|p| (p.account_id.clone(), p.ref_id.clone()))
            .collect();
        let mut seen = HashSet::new();
        for value in arr {
            let entry = parse_pending_cleanup(value)?;
            let key = (entry.account_id.clone(), entry.ref_id.clone());
            if published_cf.contains(&key) || !seen.insert(key) {
                continue;
            }
            pending_cleanups.push(entry);
        }
    }
    let mut unanswered = Vec::new();
    if let Some(arr) = obj.get("unanswered").and_then(Value::as_array) {
        for value in arr.iter().take(MAX_UNANSWERED) {
            let Some(entry) = parse_unanswered(value) else {
                continue;
            };
            if !ids.insert(entry.id.clone()) {
                continue;
            }
            unanswered.push(entry);
        }
    }
    Some(SharingFile {
        version: STORE_VERSION,
        account,
        published,
        auto,
        pending_cleanups,
        unanswered,
    })
}

fn parse_account(raw: &Value) -> Option<StoredAccount> {
    let obj = raw.as_object()?;
    let account_id = obj.get("accountId")?.as_str()?;
    let subdomain = obj.get("subdomain")?.as_str()?;
    let token = obj.get("token")?.as_str()?;
    let plain_text = obj.get("plainText")?.as_bool()?;
    if !is_cloudflare_account_id(account_id)
        || !is_dns_subdomain(subdomain)
        || token.is_empty()
        || token.encode_utf16().count() > MAX_TOKEN_CHARS
    {
        return None;
    }
    Some(StoredAccount {
        account_id: account_id.to_owned(),
        subdomain: subdomain.to_owned(),
        token: token.to_owned(),
        plain_text,
    })
}

fn parse_auto(raw: &Value) -> Option<Option<AutoState>> {
    if raw.is_null() {
        return Some(None);
    }
    let obj = raw.as_object()?;
    let enabled = obj.get("enabled")?.as_bool()?;
    let confirmed = obj.get("confirmed")?.as_bool()?;
    let chosen = obj.get("chosen").and_then(Value::as_bool) == Some(true);
    let since_val = obj.get("since")?;
    let since = if since_val.is_null() {
        None
    } else {
        let f = since_val.as_f64()?;
        if !f.is_finite() || f < 0.0 || f > MAX_SAFE_INTEGER as f64 {
            return None;
        }
        Some(f.trunc() as u64)
    };
    let account_val = obj.get("accountId")?;
    let account_id = if account_val.is_null() {
        None
    } else {
        let s = account_val.as_str()?;
        if !is_kettu_account(s) {
            return None;
        }
        Some(s.to_owned())
    };
    let declined_arr = obj.get("declined")?.as_array()?;
    if declined_arr.len() > MAX_DECLINED {
        return None;
    }
    let mut declined = Vec::with_capacity(declined_arr.len());
    let mut seen = HashSet::with_capacity(declined_arr.len());
    for item in declined_arr {
        let id = item.as_str()?;
        if !is_artifact_id(id) {
            return None;
        }
        if seen.insert(id.to_owned()) {
            declined.push(id.to_owned());
        }
    }
    Some(Some(AutoState {
        enabled,
        confirmed,
        chosen,
        since,
        account_id,
        declined,
    }))
}

fn parse_page(raw: &Value, file_version: u64) -> Option<PublishedPage> {
    let obj = raw.as_object()?;
    let id = obj.get("id")?.as_str()?;
    if !is_artifact_id(id) {
        return None;
    }
    let url = page_url(obj.get("url")?.as_str()?)?;
    let version = json_safe_u64(obj.get("version")?)?;
    if version < 1 {
        return None;
    }
    let published_at = json_safe_u64(obj.get("publishedAt")?)?;
    let account_id = obj.get("accountId")?.as_str()?;

    let target = if file_version == 1 {
        SharingTarget::Cloudflare
    } else {
        SharingTarget::parse(obj.get("target")?.as_str()?)?
    };
    let ref_id = if file_version == 1 {
        obj.get("worker")?.as_str()?
    } else {
        obj.get("ref")?.as_str()?
    };
    let account_email = if file_version == 1 {
        None
    } else {
        let email_val = obj.get("accountEmail")?;
        if email_val.is_null() {
            None
        } else {
            let s = email_val.as_str()?;
            if s.encode_utf16().count() > MAX_EMAIL_CHARS {
                return None;
            }
            Some(s.to_owned())
        }
    };

    match target {
        SharingTarget::Cloudflare => {
            if !is_cloudflare_worker(ref_id)
                || !is_cloudflare_account_id(account_id)
                || !url.starts_with("https://")
                || account_email.is_some()
            {
                return None;
            }
        }
        SharingTarget::Kettu => {
            if !is_kettu_page(ref_id) || !is_kettu_account(account_id) {
                return None;
            }
        }
    }

    let access = match obj.get("access") {
        None => ShareAccess::Public,
        Some(v) => ShareAccess::parse(v.as_str()?)?,
    };
    let code = match obj.get("code") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let s = v.as_str()?;
            if !is_access_code(s) {
                return None;
            }
            Some(s.to_owned())
        }
    };
    if (access == ShareAccess::Code) != code.is_some() {
        return None;
    }
    if target == SharingTarget::Cloudflare && access != ShareAccess::Public {
        return None;
    }

    let owner_account_id = match obj.get("ownerAccountId") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let s = v.as_str()?;
            if !is_kettu_account(s) {
                return None;
            }
            Some(s.to_owned())
        }
    };

    let unconfirmed = if target == SharingTarget::Kettu {
        obj.get("unconfirmed")
            .and_then(Value::as_str)
            .and_then(ShareAccess::parse)
    } else {
        None
    };

    let diagrams_digest = obj
        .get("diagramsDigest")
        .and_then(Value::as_str)
        .filter(|s| is_diagrams_digest(s))
        .map(str::to_owned);

    Some(PublishedPage {
        id: id.to_owned(),
        target,
        ref_id: ref_id.to_owned(),
        url,
        version,
        published_at,
        account_id: account_id.to_owned(),
        account_email,
        owner_account_id,
        access,
        code,
        unconfirmed,
        diagrams_digest,
    })
}

fn parse_pending_cleanup(raw: &Value) -> Option<PendingCleanup> {
    let obj = raw.as_object()?;
    if obj.get("target")?.as_str()? != "cloudflare" {
        return None;
    }
    let ref_id = obj.get("ref")?.as_str()?;
    let account_id = obj.get("accountId")?.as_str()?;
    if !is_cloudflare_worker(ref_id) || !is_cloudflare_account_id(account_id) {
        return None;
    }
    let artifact_id = match obj.get("artifactId") {
        None => None,
        Some(v) => {
            let s = v.as_str()?;
            if !is_artifact_id(s) {
                return None;
            }
            Some(s.to_owned())
        }
    };
    let created_at = json_safe_u64(obj.get("createdAt")?)?;
    Some(PendingCleanup {
        target: "cloudflare".to_owned(),
        ref_id: ref_id.to_owned(),
        account_id: account_id.to_owned(),
        artifact_id,
        created_at,
    })
}

fn parse_unanswered(raw: &Value) -> Option<UnansweredPublish> {
    let obj = raw.as_object()?;
    let id = obj.get("id")?.as_str()?;
    let publish_id = obj.get("publishId")?.as_str()?;
    let account_id = obj.get("accountId")?.as_str()?;
    if !is_artifact_id(id) || !is_publish_id(publish_id) || !is_kettu_account(account_id) {
        return None;
    }
    let email_val = obj.get("accountEmail")?;
    let account_email = if email_val.is_null() {
        None
    } else {
        let s = email_val.as_str()?;
        if s.encode_utf16().count() > MAX_EMAIL_CHARS {
            return None;
        }
        Some(s.to_owned())
    };
    let version = json_safe_u64(obj.get("version")?)?;
    if version < 1 {
        return None;
    }
    let sent_at = json_safe_u64(obj.get("sentAt")?)?;
    let access = ShareAccess::parse(obj.get("access")?.as_str()?)?;
    let bytes = json_safe_u64(obj.get("bytes")?)?;
    let before = obj
        .get("before")
        .and_then(Value::as_array)
        .filter(|arr| arr.len() <= MAX_PAGES_BEFORE)
        .and_then(|arr| {
            arr.iter()
                .map(|v| {
                    let s = v.as_str()?;
                    is_kettu_page(s).then(|| s.to_owned())
                })
                .collect::<Option<Vec<String>>>()
        });
    let unmatched = (obj.get("unmatched") == Some(&Value::Bool(true))).then_some(true);
    let diagrams_digest = obj
        .get("diagramsDigest")
        .and_then(Value::as_str)
        .filter(|s| is_diagrams_digest(s))
        .map(str::to_owned);
    Some(UnansweredPublish {
        id: id.to_owned(),
        publish_id: publish_id.to_owned(),
        account_id: account_id.to_owned(),
        account_email,
        version,
        sent_at,
        access,
        bytes,
        before,
        unmatched,
        diagrams_digest,
    })
}

/// Validates `<profile>` and `<profile>/published-artifacts.json` against
/// symlinks, reparse points, and hardlinks (`nlink != 1`).
pub fn check_sharing_store(profile: &Path) -> Result<PathBuf, &'static str> {
    check_profile_dir(profile)?;
    let file = store_file(profile);
    check_store_file(&file)?;
    Ok(file)
}

/// Loads `published-artifacts.json` with symlink/hardlink checks.
/// Quarantines corrupt JSON / invalid schema files matching `SharingStore.load`.
pub fn load_sharing_file(profile: &Path) -> Result<SharingFile, &'static str> {
    let file = check_sharing_store(profile)?;
    let bytes = match read_checked_file(&file, MAX_STORE_BYTES) {
        Ok(None) => return Ok(SharingFile::default()),
        Ok(Some(bytes)) => bytes,
        Err(err) if err.kind() == io::ErrorKind::InvalidInput => {
            return Err(OPERATION_RESTRICTED);
        }
        Err(err) if err.kind() == io::ErrorKind::InvalidData => {
            quarantine_corrupt(&file);
            return Ok(SharingFile::default());
        }
        Err(_) => return Err(REQUEST_FAILED),
    };
    let parsed = std::str::from_utf8(&bytes)
        .ok()
        .map(|s| s.strip_prefix('\u{feff}').unwrap_or(s))
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|val| parse_sharing_file(&val));
    match parsed {
        Some(store) => Ok(store),
        None => {
            quarantine_corrupt(&file);
            Ok(SharingFile::default())
        }
    }
}

/// Atomically writes `published-artifacts.json` after verifying store path integrity.
pub fn save_sharing_file(profile: &Path, state: &SharingFile) -> Result<(), &'static str> {
    let file = check_sharing_store(profile)?;
    let mut text =
        serde_json::to_string_pretty(&state.to_json_value()).map_err(|_| REQUEST_FAILED)?;
    text.push('\n');
    write_file_atomic(&file, text.as_bytes())
}

fn quarantine_corrupt(file: &Path) {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let quarantine = file.with_file_name(format!("published-artifacts.corrupt-{ts}.json"));
    let _ = fs::rename(file, quarantine);
}

/// Seals a Cloudflare API token using the platform credential cipher (base64 of DPAPI bytes).
/// Refuses plaintext/unavailable ciphers (`SharingFailure::Encryption`).
pub fn encrypt_cloudflare_token(
    token: &str,
    cipher: &dyn CredentialCipher,
) -> Result<String, SharingFailure> {
    if !cipher.available() || cipher.plain_text() {
        return Err(SharingFailure::Encryption);
    }
    let encrypted = cipher
        .encrypt(token.as_bytes())
        .map_err(|_| SharingFailure::Encryption)?;
    if encrypted.is_empty() {
        return Err(SharingFailure::Encryption);
    }
    let encoded = STANDARD.encode(&encrypted);
    if encoded.encode_utf16().count() > MAX_TOKEN_CHARS {
        return Err(SharingFailure::Encryption);
    }
    Ok(encoded)
}

/// Decrypts a stored Cloudflare API token into a zeroing `SecretBytes` buffer.
pub fn decrypt_cloudflare_token(
    stored: &StoredAccount,
    cipher: &dyn CredentialCipher,
) -> Result<SecretBytes, SharingFailure> {
    if stored.plain_text || !cipher.available() || cipher.plain_text() {
        return Err(SharingFailure::Encryption);
    }
    let ciphertext = STANDARD
        .decode(stored.token.as_bytes())
        .map_err(|_| SharingFailure::Encryption)?;
    let plain = cipher
        .decrypt(&ciphertext)
        .map_err(|_| SharingFailure::Encryption)?;
    let text = std::str::from_utf8(&plain).map_err(|_| SharingFailure::Encryption)?;
    if !is_cloudflare_token(text) {
        return Err(SharingFailure::Encryption);
    }
    Ok(SecretBytes::new(plain))
}

/// Generates a random RFC 4122 UUID v4 string (`xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx`).
pub fn random_uuid_v4() -> Result<String, &'static str> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| REQUEST_FAILED)?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Ok(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15],
    ))
}

/// Sanitizes a Cloudflare account display name for wire output, matching `live-artifact-sharing.ts`.
pub fn sanitize_cloudflare_account_name(name: &str, token: &str) -> String {
    if !token.is_empty() && name.contains(token) {
        return "Cloudflare".to_owned();
    }
    let replaced: String = name
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let mut units = 0usize;
    let mut end = replaced.len();
    for (idx, ch) in replaced.char_indices() {
        let len = ch.len_utf16();
        if units + len > 90 {
            end = idx;
            break;
        }
        units += len;
    }
    replaced[..end].to_owned()
}
