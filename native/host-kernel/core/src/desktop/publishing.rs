//! Native desktop artifact publishing service (`published-artifacts.json`,
//! kettu.page, and Cloudflare Workers Static Assets).
//!
//! Implements the six `"settings"` channel artifact sharing actions from
//! `native/desktop/preview/live-artifact-sharing.ts`:
//! - `artifactSharing`
//! - `setArtifactAuto`
//! - `connectCloudflare`
//! - `removeCloudflare`
//! - `copyPublished`
//! - `unpublishArtifact`
//!
//! Invariants:
//! - Never returns Cloudflare tokens, Cloudflare/Kettu account IDs, emails,
//!   raw artifact IDs, access codes, request headers, or raw network errors in
//!   wire payloads or events.
//! - Enforces profile containment, symlink/reparse-point/hardlink rejection,
//!   cloud-off isolation, single-use 5-minute consent approvals, and
//!   platform-encrypted token storage without plaintext fallback.

pub mod auto;
pub mod canvas;
pub mod clipboard;
pub mod cloudflare;
pub mod diagrams;
pub mod kettu;
pub mod store;
pub mod viewers;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

use crate::desktop::account::store::{
    AccountLoadState, CONFLICT, INVALID_REQUEST, OPERATION_RESTRICTED, REQUEST_FAILED,
    json_safe_u64, read_account_state, sha256_hex,
};
use crate::desktop::account::vault::{CredentialCipher, SecretBytes, SystemCredentialCipher};

use auto::{
    AUTO_LIMITED_RETRY_MS, AUTO_OFFLINE_RETRY_MS, AUTO_SETTLE_MS, ArtifactBrief,
    ArtifactBundleContext, AutoStep, LocalArtifactBundle, claim_local_artifact_owner,
    list_local_artifacts, needs_diagram_update, plan_auto_with_diagrams,
    read_local_artifact_bundle,
};
use clipboard::{ClipboardCopy, SystemClipboard};
use cloudflare::{
    CloudflarePublishError, CloudflareTransport, ReqwestCloudflareTransport, account_subdomain,
    existing_workers, find_accounts, publish_worker, unpublish_worker, update_worker, worker_name,
};
use diagrams::{
    DiagramRasterizer, ResolvedEmbeddedDiagrams, StaleDiagramEntry,
    resolve_local_artifact_embedded_diagrams,
};
use kettu::{
    KettuPage, KettuTokenProvider, KettuTransport, METADATA_TIMEOUT_MS, ReqwestKettuTransport,
    SETTLE_TIMEOUT_MS, SETTLED_AFTER_MS, UnansweredFinding, find_published, list_pages,
    publish_page, resolve_kettu_base, unpublish_page, update_page, with_kettu_token_at,
};
use store::{
    AutoBlock, AutoState, PendingCleanup, PublishedPage, ShareAccess, SharingError, SharingFailure,
    SharingFile, SharingTarget, StoredAccount, UnansweredPublish, artifact_digest,
    check_sharing_store, decrypt_cloudflare_token, encrypt_cloudflare_token, is_access_code,
    is_artifact_id, is_cloudflare_token, load_sharing_file, page_key, random_uuid_v4,
    same_published_page, sanitize_cloudflare_account_name, save_sharing_file, store_file,
    wire_address, wire_subdomain,
};
use viewers::{PublishLocale, ViewerAssetsProvider};

const UNEXPECTED_FIELD: &str = "unexpected_field";
const CHOICES_TTL_MS: u64 = 120_000;
const CONSENT_TTL_MS: u64 = 5 * 60_000;
const MAX_CHOICES: usize = 100;

/// Returns `true` when `action` is one of the six settings artifact sharing actions.
pub fn is_action(action: &str) -> bool {
    matches!(
        action,
        "artifactSharing"
            | "setArtifactAuto"
            | "connectCloudflare"
            | "removeCloudflare"
            | "copyPublished"
            | "unpublishArtifact"
    )
}

/// Evaluates `effectiveDesktopCloudEnabled` matching `src/shared/settings-cloud.ts`.
pub fn effective_cloud_enabled(raw: &Value) -> Result<bool, &'static str> {
    let map = match raw {
        Value::Null => return Ok(true),
        Value::Object(map) => map,
        _ => return Ok(false),
    };
    if matches!(map.get("unread"), Some(Value::Bool(true))) {
        return Err(OPERATION_RESTRICTED);
    }
    let onboarding_selected = match map.get("onboarding") {
        None | Some(Value::Null) => true,
        Some(Value::Object(obj)) => {
            obj.get("done") == Some(&Value::Bool(true))
                || matches!(
                    obj.get("step").and_then(Value::as_str),
                    Some("sign-in" | "agents")
                )
        }
        _ => false,
    };
    let cloud_enabled = match map.get("cloud") {
        None | Some(Value::Null) => true,
        Some(Value::Object(obj)) => obj.get("enabled").and_then(Value::as_bool).unwrap_or(true),
        _ => false,
    };
    Ok(onboarding_selected && cloud_enabled)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KettuAccountInfo {
    pub id: String,
    pub email: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct StorageUsage {
    account_id: String,
    used: u64,
    limit: u64,
}

#[derive(Clone, Debug)]
struct ListedPages {
    account_id: String,
    pages: Vec<KettuPage>,
}

#[derive(Clone, Debug)]
struct PendingChoices {
    items: Vec<String>,
    fingerprint: String,
    expires: u64,
}

#[derive(Clone, Debug)]
struct ConsentApproval {
    owner: String,
    approval: String,
    expires: u64,
}

#[derive(Clone, Debug)]
struct SkippedEntry {
    version: u64,
    diagrams_digest: Option<String>,
    reason: Option<AutoBlock>,
}

/// Optional desktop-supplied hooks for viewer bundles, SVG->PNG diagram rasterization
/// (e.g. `resvg`), custom OAuth token acquisition, and UI locale override.
#[derive(Clone, Default)]
pub struct PublishingHooks {
    pub viewer_assets: Option<Arc<dyn ViewerAssetsProvider>>,
    pub rasterize_diagram: Option<Arc<dyn DiagramRasterizer>>,
    pub kettu_tokens: Option<Arc<dyn KettuTokenProvider>>,
    pub locale_override: Option<PublishLocale>,
}

/// Internal Cloudflare token synchronization operation matching `LiveArtifactSharing.syncCloudflare`.
pub enum SyncCloudflareOp<'a> {
    Read,
    Remove,
    Set(&'a str),
}

/// Outcome returned by a single publishing request or background auto-publish round.
#[derive(Debug)]
pub struct ActionOutcome {
    pub response: Value,
    pub events: Vec<Value>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ResumeOutcome {
    Untouched,
    Loaded { auto_enabled: bool },
    Failed,
}

/// Runtime hooks injected for deterministic unit testing without touching live services.
pub trait RuntimeDeps: Sync {
    fn now_ms(&self) -> u64;
    fn kettu_base(&self) -> String;
    fn kettu_account(
        &self,
        profile: &Path,
        cloud_enabled: bool,
    ) -> Result<Option<KettuAccountInfo>, &'static str>;
    fn cipher(&self) -> &dyn CredentialCipher;
    fn clipboard(&self) -> &dyn ClipboardCopy;
    fn cloudflare_transport(
        &self,
        raw_settings: &Value,
    ) -> Result<Box<dyn CloudflareTransport>, SharingError>;
    fn with_kettu(
        &self,
        profile: &Path,
        raw_settings: &Value,
        account_id: &str,
        cloud_enabled: bool,
        call: &mut dyn FnMut(&dyn KettuTransport, &str, &str) -> Result<Value, SharingError>,
    ) -> Result<Value, SharingError>;
    fn list_artifacts(&self, profile: &Path) -> Option<Vec<ArtifactBrief>>;
    fn read_artifact_bundle(
        &self,
        profile: &Path,
        raw_settings: &Value,
        id: &str,
        version: u64,
        active_account_id: Option<&str>,
    ) -> Result<LocalArtifactBundle, SharingFailure>;
    fn resolve_embedded_diagrams(
        &self,
        profile: &Path,
        id: &str,
        version: u64,
        active_account_id: Option<&str>,
    ) -> Result<Option<ResolvedEmbeddedDiagrams>, SharingFailure> {
        resolve_local_artifact_embedded_diagrams(profile, id, version, active_account_id)
    }
    fn claim_owner(&self, profile: &Path, id: &str, account_id: &str);
}

#[derive(Default)]
pub struct LiveRuntimeDeps {
    hooks: PublishingHooks,
}

impl LiveRuntimeDeps {
    pub fn with_hooks(hooks: PublishingHooks) -> Self {
        Self { hooks }
    }
}

impl RuntimeDeps for LiveRuntimeDeps {
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64
    }

    fn kettu_base(&self) -> String {
        resolve_kettu_base(std::env::var("KETTU_ACCOUNT_URL").ok().as_deref())
    }

    fn kettu_account(
        &self,
        profile: &Path,
        cloud_enabled: bool,
    ) -> Result<Option<KettuAccountInfo>, &'static str> {
        if !cloud_enabled {
            return Ok(None);
        }
        match read_account_state(profile) {
            AccountLoadState::SignedOut => Ok(None),
            AccountLoadState::SignedIn(acc) => Ok(Some(KettuAccountInfo {
                id: acc.profile.id,
                email: acc.profile.email,
            })),
            AccountLoadState::Unavailable => Err(REQUEST_FAILED),
        }
    }

    fn cipher(&self) -> &dyn CredentialCipher {
        &SystemCredentialCipher
    }

    fn clipboard(&self) -> &dyn ClipboardCopy {
        &SystemClipboard
    }

    fn cloudflare_transport(
        &self,
        raw_settings: &Value,
    ) -> Result<Box<dyn CloudflareTransport>, SharingError> {
        Ok(Box::new(ReqwestCloudflareTransport::new(raw_settings)?))
    }

    fn with_kettu(
        &self,
        profile: &Path,
        raw_settings: &Value,
        account_id: &str,
        cloud_enabled: bool,
        call: &mut dyn FnMut(&dyn KettuTransport, &str, &str) -> Result<Value, SharingError>,
    ) -> Result<Value, SharingError> {
        let base = self.kettu_base();
        let transport = ReqwestKettuTransport::new(raw_settings.clone());
        let now = || {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        };
        with_kettu_token_at(
            profile,
            raw_settings,
            &base,
            account_id,
            cloud_enabled,
            self.hooks.kettu_tokens.as_deref(),
            &SystemCredentialCipher,
            None,
            &|key| std::env::var(key).ok(),
            &now,
            |token| call(&transport, &base, token),
        )
    }

    fn list_artifacts(&self, profile: &Path) -> Option<Vec<ArtifactBrief>> {
        list_local_artifacts(profile)
    }

    fn read_artifact_bundle(
        &self,
        profile: &Path,
        raw_settings: &Value,
        id: &str,
        version: u64,
        active_account_id: Option<&str>,
    ) -> Result<LocalArtifactBundle, SharingFailure> {
        let locale = self
            .hooks
            .locale_override
            .unwrap_or_else(|| PublishLocale::from_settings(raw_settings));
        let ctx = ArtifactBundleContext {
            active_account_id,
            locale,
            viewer_assets: self.hooks.viewer_assets.as_deref(),
            rasterize_diagram: self.hooks.rasterize_diagram.as_deref(),
        };
        read_local_artifact_bundle(profile, id, version, &ctx)
    }

    fn claim_owner(&self, profile: &Path, id: &str, account_id: &str) {
        claim_local_artifact_owner(profile, id, account_id);
    }
}

/// Stateful artifact publishing engine owned by the desktop broker.
#[derive(Default)]
pub struct Engine {
    hooks: PublishingHooks,
    loaded: bool,
    closed: bool,
    store: SharingFile,
    dirty: bool,
    kettu_seen: Option<String>,
    storage: Option<StorageUsage>,
    listed: Option<ListedPages>,
    kettu_unreached: bool,
    locked: HashSet<(String, String)>,
    lost_at: HashMap<String, u64>,
    skipped: HashMap<String, SkippedEntry>,
    stale_diagrams: HashMap<String, StaleDiagramEntry>,
    artifact_owners: HashMap<String, Option<String>>,
    auto_held: bool,
    auto_due: Option<u64>,
    choices: Option<PendingChoices>,
    consent: Option<ConsentApproval>,
}

impl Engine {
    pub fn with_hooks(hooks: PublishingHooks) -> Self {
        Self {
            hooks,
            ..Self::default()
        }
    }

    pub fn set_hooks(&mut self, hooks: PublishingHooks) {
        self.hooks = hooks;
    }

    pub fn hooks(&self) -> &PublishingHooks {
        &self.hooks
    }
    pub fn close(&mut self) {
        self.closed = true;
        self.choices = None;
        self.consent = None;
        self.auto_due = None;
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    pub fn auto_deadline(&self) -> Option<u64> {
        if self.closed { None } else { self.auto_due }
    }

    pub fn clear_auto_deadline(&mut self) {
        self.auto_due = None;
    }

    pub fn schedule_auto_if_active(&mut self, now: u64, delay_ms: u64) {
        if self.closed || !self.loaded {
            return;
        }
        if self.store.auto.as_ref().is_some_and(|a| a.enabled) {
            self.schedule_auto_at(now, delay_ms);
        }
    }

    pub fn settings_changed(&mut self, before: &Value, after: &Value) {
        let relevant = ["cloud", "onboarding", "proxy", "networkProxy"]
            .iter()
            .any(|k| before.get(*k) != after.get(*k));
        if !relevant {
            return;
        }
        let cloud_after = effective_cloud_enabled(after).unwrap_or(false);
        if !cloud_after {
            self.consent = None;
            self.auto_held = false;
            self.auto_due = None;
            self.storage = None;
            self.listed = None;
            self.stale_diagrams.clear();
        }
    }

    /// Mirrors `LiveArtifactSharing.resume()`: avoids touching untouched profiles.
    pub fn resume(&mut self, profile: &Path, raw_settings: &Value) -> ResumeOutcome {
        let deps = LiveRuntimeDeps::with_hooks(self.hooks.clone());
        self.resume_with(profile, raw_settings, &deps)
    }

    pub fn resume_with(
        &mut self,
        profile: &Path,
        raw_settings: &Value,
        deps: &dyn RuntimeDeps,
    ) -> ResumeOutcome {
        if self.closed || !profile.is_absolute() {
            return ResumeOutcome::Failed;
        }
        let file = store_file(profile);
        match fs::symlink_metadata(&file) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => return ResumeOutcome::Untouched,
            Err(_) => return ResumeOutcome::Failed,
            Ok(_) => {}
        }
        let cloud = match effective_cloud_enabled(raw_settings) {
            Ok(c) => c,
            Err(_) => return ResumeOutcome::Failed,
        };
        if self.ensure_loaded(profile, cloud, deps).is_err() {
            return ResumeOutcome::Failed;
        }
        let auto_enabled = self.store.auto.as_ref().is_some_and(|a| a.enabled);
        if auto_enabled {
            self.schedule_auto_at(deps.now_ms(), AUTO_SETTLE_MS);
        }
        ResumeOutcome::Loaded { auto_enabled }
    }

    /// Handles an account sign-in/sign-out/switch notification.
    pub fn account_changed(
        &mut self,
        profile: &Path,
        raw_settings: &Value,
    ) -> Result<Vec<Value>, &'static str> {
        let deps = LiveRuntimeDeps::with_hooks(self.hooks.clone());
        self.account_changed_with(profile, raw_settings, &deps)
    }

    pub fn account_changed_with(
        &mut self,
        profile: &Path,
        raw_settings: &Value,
        deps: &dyn RuntimeDeps,
    ) -> Result<Vec<Value>, &'static str> {
        if self.closed || !self.loaded {
            return Ok(Vec::new());
        }
        let cloud = effective_cloud_enabled(raw_settings)?;
        let owner = deps.kettu_account(profile, cloud)?;
        let now = deps.now_ms();
        let changed = self.sync_kettu_account(owner.as_ref(), now);
        let mut events = Vec::new();
        if changed {
            self.flush_if_dirty(profile)?;
            let status = self.project_snapshot(owner.as_ref(), cloud, now)?;
            events.push(json!({ "event": "artifactSharing", "status": status }));
            if owner.is_some() && self.store.auto.as_ref().is_some_and(|a| a.enabled) {
                self.schedule_auto_at(now, AUTO_SETTLE_MS);
            }
        }
        Ok(events)
    }

    /// Handles one of the six `"settings"` channel artifact sharing requests.
    pub fn handle_request(
        &mut self,
        profile: &Path,
        raw_settings: &Value,
        data: &Value,
        cancelled: &AtomicBool,
    ) -> Result<ActionOutcome, &'static str> {
        let deps = LiveRuntimeDeps::with_hooks(self.hooks.clone());
        self.handle_request_with(profile, raw_settings, data, cancelled, &deps)
    }

    pub fn handle_request_with(
        &mut self,
        profile: &Path,
        raw_settings: &Value,
        data: &Value,
        cancelled: &AtomicBool,
        deps: &dyn RuntimeDeps,
    ) -> Result<ActionOutcome, &'static str> {
        self.check_alive(profile, cancelled)?;
        let obj = data.as_object().ok_or(INVALID_REQUEST)?;
        let action = obj
            .get("action")
            .and_then(Value::as_str)
            .ok_or(INVALID_REQUEST)?;
        let cloud = effective_cloud_enabled(raw_settings)?;
        self.ensure_loaded(profile, cloud, deps)?;
        check_sharing_store(profile)?;
        self.check_alive(profile, cancelled)?;

        let owner = deps.kettu_account(profile, cloud)?;
        let now = deps.now_ms();
        let mut events = Vec::new();
        if self.sync_kettu_account(owner.as_ref(), now) {
            let status = self.project_snapshot(owner.as_ref(), cloud, now)?;
            events.push(json!({ "event": "artifactSharing", "status": status }));
        }

        match action {
            "artifactSharing" => {
                only_fields(obj, &[])?;
                if cloud && let Some(acc) = owner.as_ref() {
                    let changed =
                        self.refresh_kettu(profile, raw_settings, acc, cloud, cancelled, deps);
                    let cf_changed = self.drain_cloudflare_cleanups(
                        profile,
                        raw_settings,
                        None,
                        cancelled,
                        deps,
                    );
                    let diag_changed = self.refresh_diagrams(profile, Some(acc), deps);
                    if changed || cf_changed || diag_changed {
                        self.flush_if_dirty(profile)?;
                        let status = self.project_snapshot(owner.as_ref(), cloud, deps.now_ms())?;
                        events.push(json!({ "event": "artifactSharing", "status": status }));
                    }
                }
                let status = self.project_snapshot(owner.as_ref(), cloud, deps.now_ms())?;
                Ok(ActionOutcome {
                    response: json!({ "status": status }),
                    events,
                })
            }
            "setArtifactAuto" => {
                only_fields(obj, &["value", "confirmed", "approval"])?;
                let value = obj
                    .get("value")
                    .and_then(Value::as_bool)
                    .ok_or(INVALID_REQUEST)?;
                if !cloud {
                    return Err(OPERATION_RESTRICTED);
                }
                let auto_enabled = self.auto_state(owner.as_ref(), now).enabled;
                let notice = self.is_auto_notice(owner.as_ref(), now);
                if obj.contains_key("confirmed")
                    || obj.contains_key("approval")
                    || (notice && value)
                {
                    let prior = self.consent.as_ref().ok_or(OPERATION_RESTRICTED)?;
                    let owner_id = owner.as_ref().map(|o| o.id.as_str());
                    if !auto_enabled
                        || !notice
                        || Some(prior.owner.as_str()) != owner_id
                        || prior.expires <= now
                        || obj.get("confirmed") != Some(&Value::Bool(value))
                        || obj.get("approval").and_then(Value::as_str)
                            != Some(prior.approval.as_str())
                    {
                        return Err(OPERATION_RESTRICTED);
                    }
                }
                self.consent = None;
                let restart = value && !auto_enabled;
                let answered = value && notice;
                let next_auto = {
                    let cur = self.auto_state(owner.as_ref(), now);
                    AutoState {
                        enabled: value,
                        confirmed: cur.confirmed || answered,
                        chosen: true,
                        since: if restart {
                            owner.as_ref().map(|_| now)
                        } else {
                            cur.since
                        },
                        account_id: if restart {
                            owner.as_ref().map(|o| o.id.clone())
                        } else {
                            cur.account_id
                        },
                        declined: cur.declined,
                    }
                };
                self.store.auto = Some(next_auto);
                self.dirty = true;
                self.skipped.clear();
                self.auto_held = false;
                if value {
                    self.schedule_auto_at(now, 0);
                } else {
                    self.auto_due = None;
                }
                self.flush_if_dirty(profile)?;
                let status = self.project_snapshot(owner.as_ref(), cloud, now)?;
                events.push(json!({ "event": "artifactSharing", "status": status.clone() }));
                Ok(ActionOutcome {
                    response: json!({ "status": status }),
                    events,
                })
            }
            "connectCloudflare" => {
                only_fields(obj, &["token", "index"])?;
                let token = obj
                    .get("token")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if !is_cloudflare_token(token) {
                    return Ok(ActionOutcome {
                        response: json!({ "failed": SharingFailure::InvalidToken.as_str() }),
                        events,
                    });
                }
                let selected_id = if let Some(raw_index) = obj.get("index") {
                    let idx = json_safe_u64(raw_index)
                        .and_then(|v| usize::try_from(v).ok())
                        .ok_or(CONFLICT)?;
                    let pending = self.choices.as_ref().ok_or(CONFLICT)?;
                    if pending.expires <= now
                        || pending.fingerprint != sha256_hex(token.as_bytes())
                        || idx >= pending.items.len()
                    {
                        return Err(CONFLICT);
                    }
                    Some(pending.items[idx].clone())
                } else {
                    None
                };
                self.choices = None;

                let cipher = deps.cipher();
                if !cipher.available() || cipher.plain_text() {
                    return Ok(ActionOutcome {
                        response: json!({ "failed": SharingFailure::Encryption.as_str() }),
                        events,
                    });
                }
                let transport = match deps.cloudflare_transport(raw_settings) {
                    Ok(t) => t,
                    Err(err) => {
                        return Ok(ActionOutcome {
                            response: json!({ "failed": err.failure.as_str() }),
                            events,
                        });
                    }
                };
                if let Some(account_id) = selected_id {
                    let subdomain = match account_subdomain(
                        &*transport,
                        token,
                        &account_id,
                        cancelled,
                    ) {
                        Ok(Some(sub)) => sub,
                        Ok(None) => {
                            return Ok(ActionOutcome {
                                response: json!({ "failed": SharingFailure::NoSubdomain.as_str() }),
                                events,
                            });
                        }
                        Err(err) => {
                            return Ok(ActionOutcome {
                                response: json!({ "failed": err.failure.as_str() }),
                                events,
                            });
                        }
                    };
                    self.check_alive(profile, cancelled)?;
                    return self.commit_cloudflare_account(
                        profile,
                        raw_settings,
                        owner.as_ref(),
                        cloud,
                        account_id,
                        subdomain,
                        token,
                        events,
                        cancelled,
                        deps,
                    );
                }

                let mut accounts = match find_accounts(&*transport, token, cancelled) {
                    Ok(list) => list,
                    Err(err) => {
                        return Ok(ActionOutcome {
                            response: json!({ "failed": err.failure.as_str() }),
                            events,
                        });
                    }
                };
                if accounts.is_empty() {
                    return Ok(ActionOutcome {
                        response: json!({ "failed": SharingFailure::InvalidToken.as_str() }),
                        events,
                    });
                }
                if accounts.len() > 1 {
                    accounts.truncate(MAX_CHOICES);
                    let now_after = deps.now_ms();
                    self.choices = Some(PendingChoices {
                        items: accounts.iter().map(|a| a.id.clone()).collect(),
                        fingerprint: sha256_hex(token.as_bytes()),
                        expires: now_after.saturating_add(CHOICES_TTL_MS),
                    });
                    let wire_choices: Vec<Value> = accounts
                        .iter()
                        .enumerate()
                        .map(|(index, acc)| {
                            json!({
                                "index": index,
                                "name": sanitize_cloudflare_account_name(&acc.name, token),
                                "subdomain": wire_subdomain(acc.subdomain.as_deref()),
                            })
                        })
                        .collect();
                    return Ok(ActionOutcome {
                        response: json!({ "choices": wire_choices }),
                        events,
                    });
                }
                let only = accounts.remove(0);
                let Some(subdomain) = only.subdomain else {
                    return Ok(ActionOutcome {
                        response: json!({ "failed": SharingFailure::NoSubdomain.as_str() }),
                        events,
                    });
                };
                self.check_alive(profile, cancelled)?;
                self.commit_cloudflare_account(
                    profile,
                    raw_settings,
                    owner.as_ref(),
                    cloud,
                    only.id,
                    subdomain,
                    token,
                    events,
                    cancelled,
                    deps,
                )
            }
            "removeCloudflare" => {
                only_fields(obj, &["confirmed", "subdomain"])?;
                let current_sub = self.store.account.as_ref().map(|a| a.subdomain.as_str());
                if obj.get("confirmed") != Some(&Value::Bool(true))
                    || current_sub.is_none()
                    || obj.get("subdomain").and_then(Value::as_str) != current_sub
                {
                    return Err(CONFLICT);
                }
                self.choices = None;
                self.store.account = None;
                self.dirty = true;
                self.flush_if_dirty(profile)?;
                let status = self.project_snapshot(owner.as_ref(), cloud, deps.now_ms())?;
                events.push(json!({ "event": "artifactSharing", "status": status.clone() }));
                Ok(ActionOutcome {
                    response: json!({ "status": status }),
                    events,
                })
            }
            "copyPublished" => {
                only_fields(obj, &["key"])?;
                let key = obj.get("key").and_then(Value::as_str).ok_or(CONFLICT)?;
                let (page, _) = self
                    .find_visible_page_by_key(key, owner.as_ref())
                    .ok_or(CONFLICT)?;
                let link = wire_address(&page.url)?;
                let text = match &page.code {
                    Some(code) => format!("{link} Access code: {code}"),
                    None => link,
                };
                deps.clipboard().copy(&text, cancelled)?;
                Ok(ActionOutcome {
                    response: json!({ "copied": true }),
                    events,
                })
            }
            "unpublishArtifact" => {
                only_fields(obj, &["key", "confirmed"])?;
                let key = obj.get("key").and_then(Value::as_str).ok_or(CONFLICT)?;
                let (page, other_account) = self
                    .find_visible_page_by_key(key, owner.as_ref())
                    .ok_or(CONFLICT)?;
                if obj.get("confirmed") != Some(&Value::Bool(true))
                    || other_account
                    || (page.target == SharingTarget::Kettu && !cloud)
                {
                    return Err(OPERATION_RESTRICTED);
                }
                match self.unpublish_page_entry(
                    profile,
                    raw_settings,
                    &page,
                    owner.as_ref(),
                    cloud,
                    cancelled,
                    deps,
                )? {
                    Ok(()) => {
                        self.flush_if_dirty(profile)?;
                        let status = self.project_snapshot(owner.as_ref(), cloud, deps.now_ms())?;
                        events
                            .push(json!({ "event": "artifactSharing", "status": status.clone() }));
                        Ok(ActionOutcome {
                            response: json!({ "status": status }),
                            events,
                        })
                    }
                    Err(failure) => {
                        self.flush_if_dirty(profile)?;
                        let status = self.project_snapshot(owner.as_ref(), cloud, deps.now_ms())?;
                        events.push(json!({ "event": "artifactSharing", "status": status }));
                        Ok(ActionOutcome {
                            response: json!({ "failed": failure.as_str() }),
                            events,
                        })
                    }
                }
            }
            _ => Err(INVALID_REQUEST),
        }
    }

    /// Runs one automatic Kettu publishing round (used by background broker scheduling).
    /// When unconfirmed and eligible artifacts exist, holds upload and emits a notice
    /// with a single-use approval token without reading any artifact content.
    pub fn run_auto_round(
        &mut self,
        profile: &Path,
        raw_settings: &Value,
        cancelled: &AtomicBool,
    ) -> Result<Vec<Value>, &'static str> {
        let deps = LiveRuntimeDeps::with_hooks(self.hooks.clone());
        self.run_auto_round_with(profile, raw_settings, cancelled, &deps)
    }

    pub fn run_auto_round_with(
        &mut self,
        profile: &Path,
        raw_settings: &Value,
        cancelled: &AtomicBool,
        deps: &dyn RuntimeDeps,
    ) -> Result<Vec<Value>, &'static str> {
        self.auto_due = None;
        if self.closed || cancelled.load(Ordering::Acquire) {
            return Ok(Vec::new());
        }
        let cloud = effective_cloud_enabled(raw_settings)?;
        if !cloud {
            return Ok(Vec::new());
        }
        self.ensure_loaded(profile, cloud, deps)?;
        let Some(owner) = deps.kettu_account(profile, cloud)? else {
            return Ok(Vec::new());
        };
        let now = deps.now_ms();
        let mut events = Vec::new();
        if self.sync_kettu_account(Some(&owner), now) {
            let status = self.project_snapshot(Some(&owner), cloud, now)?;
            events.push(json!({ "event": "artifactSharing", "status": status }));
        }
        let auto = self.auto_state(Some(&owner), now);
        if !auto.enabled {
            return Ok(events);
        }
        let Some(artifacts) = deps.list_artifacts(profile) else {
            return Ok(events);
        };
        for brief in &artifacts {
            self.artifact_owners
                .insert(brief.id.clone(), brief.owner_account_id.clone());
        }
        let diagrams_updated = self.refresh_diagrams(profile, Some(&owner), deps);
        let plan_now = deps.now_ms();
        let plan = plan_auto_with_diagrams(
            &artifacts,
            &self.store.published,
            &auto,
            &owner.id,
            plan_now,
            &self.stale_diagrams,
        );
        let steps: Vec<AutoStep> = plan
            .steps
            .into_iter()
            .filter(|step| !self.is_step_skipped(step))
            .collect();
        let held = !steps.is_empty() && !auto.confirmed;
        let before_key = self.auto_status_key();
        self.auto_held = held;
        let mut retry = plan.wait;

        if !held {
            for step in steps {
                if cancelled.load(Ordering::Acquire) {
                    break;
                }
                let current_auto = self.auto_state(Some(&owner), deps.now_ms());
                let current_owner = deps.kettu_account(profile, cloud).ok().flatten();
                if !current_auto.enabled
                    || current_owner.as_ref().map(|o| o.id.as_str()) != Some(owner.id.as_str())
                {
                    break;
                }
                match self.run_auto_step(
                    profile,
                    raw_settings,
                    &step,
                    &owner,
                    cloud,
                    cancelled,
                    deps,
                ) {
                    Ok(true) => {
                        self.skipped.remove(step.id());
                        self.flush_if_dirty(profile)?;
                        let status = self.project_snapshot(Some(&owner), cloud, deps.now_ms())?;
                        events.push(json!({ "event": "artifactSharing", "status": status }));
                    }
                    Ok(false) => {}
                    Err(failure) => {
                        let again = self.record_auto_failure(&step, failure);
                        if let Some(delay) = again {
                            retry = Some(match retry {
                                Some(prev) => prev.min(delay),
                                None => delay,
                            });
                        }
                        if again.is_some()
                            || matches!(
                                failure,
                                SharingFailure::SignedOut | SharingFailure::OtherAccount
                            )
                        {
                            break;
                        }
                    }
                }
            }
        }

        if diagrams_updated || self.auto_status_key() != before_key {
            self.flush_if_dirty(profile)?;
            let status = self.project_snapshot(Some(&owner), cloud, deps.now_ms())?;
            events.push(json!({ "event": "artifactSharing", "status": status }));
        }
        if let Some(delay) = retry {
            self.schedule_auto_at(deps.now_ms(), delay.max(AUTO_SETTLE_MS));
        }
        Ok(events)
    }

    #[allow(clippy::too_many_arguments)]
    fn commit_cloudflare_account(
        &mut self,
        profile: &Path,
        raw_settings: &Value,
        owner: Option<&KettuAccountInfo>,
        cloud: bool,
        account_id: String,
        subdomain: String,
        token: &str,
        mut events: Vec<Value>,
        cancelled: &AtomicBool,
        deps: &dyn RuntimeDeps,
    ) -> Result<ActionOutcome, &'static str> {
        let encrypted = match encrypt_cloudflare_token(token, deps.cipher()) {
            Ok(enc) => enc,
            Err(failure) => {
                return Ok(ActionOutcome {
                    response: json!({ "failed": failure.as_str() }),
                    events,
                });
            }
        };
        self.store.account = Some(StoredAccount {
            account_id: account_id.clone(),
            subdomain,
            token: encrypted,
            plain_text: false,
        });
        self.dirty = true;
        self.flush_if_dirty(profile)?;
        let _ = self.drain_cloudflare_cleanups(
            profile,
            raw_settings,
            Some(&account_id),
            cancelled,
            deps,
        );
        self.flush_if_dirty(profile)?;
        let status = self.project_snapshot(owner, cloud, deps.now_ms())?;
        events.push(json!({ "event": "artifactSharing", "status": status.clone() }));
        Ok(ActionOutcome {
            response: json!({ "status": status }),
            events,
        })
    }

    /// Publishes an artifact version to Kettu or Cloudflare (or updates it when already published
    /// on the same target), baking typed viewer bundles and embedded diagrams.
    #[allow(clippy::too_many_arguments)]
    pub fn publish_artifact(
        &mut self,
        profile: &Path,
        raw_settings: &Value,
        artifact_id: &str,
        version: u64,
        target: SharingTarget,
        access: ShareAccess,
        code: Option<&str>,
        cancelled: &AtomicBool,
    ) -> Result<Result<ActionOutcome, SharingFailure>, &'static str> {
        let deps = LiveRuntimeDeps::with_hooks(self.hooks.clone());
        self.publish_artifact_with(
            profile,
            raw_settings,
            artifact_id,
            version,
            target,
            access,
            code,
            cancelled,
            &deps,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn publish_artifact_with(
        &mut self,
        profile: &Path,
        raw_settings: &Value,
        artifact_id: &str,
        version: u64,
        target: SharingTarget,
        access: ShareAccess,
        code: Option<&str>,
        cancelled: &AtomicBool,
        deps: &dyn RuntimeDeps,
    ) -> Result<Result<ActionOutcome, SharingFailure>, &'static str> {
        self.check_alive(profile, cancelled)?;
        if !is_artifact_id(artifact_id) || version < 1 {
            return Ok(Err(SharingFailure::Failed));
        }
        if let Some(c) = code
            && (target != SharingTarget::Kettu || access != ShareAccess::Code || !is_access_code(c))
        {
            return Ok(Err(SharingFailure::InvalidCode));
        }
        let cloud = effective_cloud_enabled(raw_settings)?;
        self.ensure_loaded(profile, cloud, deps)?;
        check_sharing_store(profile)?;
        let owner = deps.kettu_account(profile, cloud)?;
        let now = deps.now_ms();
        let mut events = Vec::new();
        if self.sync_kettu_account(owner.as_ref(), now) {
            let status = self.project_snapshot(owner.as_ref(), cloud, now)?;
            events.push(json!({ "event": "artifactSharing", "status": status }));
        }

        if let Some(existing) = self
            .store
            .published
            .iter()
            .find(|p| p.id == artifact_id && self.is_page_visible(p, owner.as_ref()))
            .cloned()
        {
            if existing.target != target {
                return Ok(Err(SharingFailure::Failed));
            }
            return self.update_page_entry(
                profile,
                raw_settings,
                &existing,
                version,
                owner.as_ref(),
                cloud,
                events,
                cancelled,
                deps,
            );
        }

        match target {
            SharingTarget::Kettu => {
                if !cloud {
                    return Ok(Err(SharingFailure::SignedOut));
                }
                let Some(kettu_owner) = owner.as_ref() else {
                    return Ok(Err(SharingFailure::SignedOut));
                };
                let (files, resolved_version, diagrams_digest) = match deps.read_artifact_bundle(
                    profile,
                    raw_settings,
                    artifact_id,
                    version,
                    Some(&kettu_owner.id),
                ) {
                    Ok(LocalArtifactBundle::Ready {
                        files,
                        version,
                        diagrams_digest,
                        ..
                    }) => (files, version, diagrams_digest),
                    Ok(LocalArtifactBundle::NotFound) => return Ok(Err(SharingFailure::NotFound)),
                    Ok(LocalArtifactBundle::Unsupported) => {
                        return Ok(Err(SharingFailure::Unavailable));
                    }
                    Err(failure) => return Ok(Err(failure)),
                };
                let publish_id = match random_uuid_v4() {
                    Ok(id) => id,
                    Err(_) => return Ok(Err(SharingFailure::Failed)),
                };
                let total_bytes: u64 = files.iter().map(|f| f.bytes.len() as u64).sum();
                let before = self
                    .listed
                    .as_ref()
                    .filter(|l| l.account_id == kettu_owner.id)
                    .map(|l| l.pages.iter().map(|p| p.id.clone()).collect());
                self.set_unanswered(UnansweredPublish {
                    id: artifact_id.to_owned(),
                    publish_id: publish_id.clone(),
                    account_id: kettu_owner.id.clone(),
                    account_email: Some(kettu_owner.email.clone()),
                    version: resolved_version,
                    sent_at: deps.now_ms(),
                    access,
                    bytes: total_bytes,
                    before,
                    unmatched: None,
                    diagrams_digest: diagrams_digest.clone(),
                });
                self.flush_if_dirty(profile)?;

                let res = deps.with_kettu(
                    profile,
                    raw_settings,
                    &kettu_owner.id,
                    cloud,
                    &mut |transport, base, token| {
                        let published = publish_page(
                            transport,
                            base,
                            cloud,
                            token,
                            &files,
                            access,
                            code,
                            Some(&publish_id),
                            cancelled,
                        )?;
                        Ok(json!({
                            "url": published.url,
                            "ref": published.ref_id,
                            "access": published.access.as_str(),
                            "code": published.code,
                        }))
                    },
                );
                match res {
                    Ok(val) => {
                        let url = val["url"].as_str().unwrap_or_default().to_owned();
                        let ref_id = val["ref"].as_str().unwrap_or_default().to_owned();
                        let given_access = val["access"]
                            .as_str()
                            .and_then(ShareAccess::parse)
                            .unwrap_or(access);
                        let given_code = val["code"].as_str().map(str::to_owned);
                        self.artifact_owners
                            .insert(artifact_id.to_owned(), Some(kettu_owner.id.clone()));
                        deps.claim_owner(profile, artifact_id, &kettu_owner.id);
                        self.put_page(PublishedPage {
                            id: artifact_id.to_owned(),
                            target: SharingTarget::Kettu,
                            ref_id,
                            url,
                            version: resolved_version,
                            published_at: deps.now_ms(),
                            account_id: kettu_owner.id.clone(),
                            account_email: Some(kettu_owner.email.clone()),
                            owner_account_id: None,
                            access: given_access,
                            code: given_code,
                            unconfirmed: None,
                            diagrams_digest,
                        });
                        self.undecline_artifact(artifact_id);
                        let _ = self.list_kettu(
                            profile,
                            raw_settings,
                            kettu_owner,
                            cloud,
                            Some(artifact_id),
                            false,
                            cancelled,
                            deps,
                        );
                        self.flush_if_dirty(profile)?;
                        let status = self.project_snapshot(owner.as_ref(), cloud, deps.now_ms())?;
                        events
                            .push(json!({ "event": "artifactSharing", "status": status.clone() }));
                        Ok(Ok(ActionOutcome {
                            response: json!({ "status": status }),
                            events,
                        }))
                    }
                    Err(err) => {
                        if !err.uncertain {
                            self.drop_unanswered(&publish_id);
                            self.flush_if_dirty(profile)?;
                            return Ok(Err(err.failure));
                        }
                        self.lost_at.insert(publish_id, deps.now_ms());
                        let _ = self.list_kettu(
                            profile,
                            raw_settings,
                            kettu_owner,
                            cloud,
                            Some(artifact_id),
                            true,
                            cancelled,
                            deps,
                        );
                        self.flush_if_dirty(profile)?;
                        if self.store.published.iter().any(|p| p.id == artifact_id) {
                            let status =
                                self.project_snapshot(owner.as_ref(), cloud, deps.now_ms())?;
                            events.push(
                                json!({ "event": "artifactSharing", "status": status.clone() }),
                            );
                            return Ok(Ok(ActionOutcome {
                                response: json!({ "status": status }),
                                events,
                            }));
                        }
                        Ok(Err(err.failure))
                    }
                }
            }
            SharingTarget::Cloudflare => {
                let Some(account) = self.store.account.clone() else {
                    return Ok(Err(SharingFailure::NoAccount));
                };
                let token = match decrypt_cloudflare_token(&account, deps.cipher()) {
                    Ok(t) => t,
                    Err(failure) => return Ok(Err(failure)),
                };
                let token_str = match token.as_str() {
                    Ok(s) => s,
                    Err(_) => return Ok(Err(SharingFailure::Encryption)),
                };
                let transport = match deps.cloudflare_transport(raw_settings) {
                    Ok(t) => t,
                    Err(err) => return Ok(Err(err.failure)),
                };
                let (files, resolved_version, owner_account_id, diagrams_digest) = match deps
                    .read_artifact_bundle(
                        profile,
                        raw_settings,
                        artifact_id,
                        version,
                        owner.as_ref().map(|o| o.id.as_str()),
                    ) {
                    Ok(LocalArtifactBundle::Ready {
                        files,
                        version,
                        owner_account_id,
                        diagrams_digest,
                    }) => (files, version, owner_account_id, diagrams_digest),
                    Ok(LocalArtifactBundle::NotFound) => return Ok(Err(SharingFailure::NotFound)),
                    Ok(LocalArtifactBundle::Unsupported) => {
                        return Ok(Err(SharingFailure::Unavailable));
                    }
                    Err(failure) => return Ok(Err(failure)),
                };

                let reuse_worker = self
                    .store
                    .pending_cleanups
                    .iter()
                    .find(|c| {
                        c.account_id == account.account_id
                            && c.artifact_id.as_deref() == Some(artifact_id)
                    })
                    .map(|c| c.ref_id.clone());
                let allocated = match reuse_worker.clone() {
                    Some(existing_ref) => existing_ref,
                    None => match worker_name() {
                        Ok(name) => name,
                        Err(err) => return Ok(Err(err.failure)),
                    },
                };

                let mut recorded = reuse_worker.is_some();
                let mut before_script = |worker_ref: &str| -> Result<(), SharingError> {
                    if !recorded {
                        self.store.pending_cleanups.push(PendingCleanup {
                            target: "cloudflare".to_owned(),
                            ref_id: worker_ref.to_owned(),
                            account_id: account.account_id.clone(),
                            artifact_id: Some(artifact_id.to_owned()),
                            created_at: deps.now_ms(),
                        });
                        self.dirty = true;
                        recorded = true;
                    }
                    self.flush_if_dirty(profile)
                        .map_err(|_| SharingError::new(SharingFailure::Failed))
                };
                let mut noop_absent = |_: &str| {};
                let result = publish_worker(
                    &*transport,
                    token_str,
                    &account.account_id,
                    &account.subdomain,
                    &files,
                    Some(&allocated),
                    reuse_worker.is_some(),
                    cancelled,
                    &mut before_script,
                    &mut noop_absent,
                );
                match result {
                    Ok(published) => {
                        self.put_page(PublishedPage {
                            id: artifact_id.to_owned(),
                            target: SharingTarget::Cloudflare,
                            ref_id: published.ref_id,
                            url: published.url,
                            version: resolved_version,
                            published_at: deps.now_ms(),
                            account_id: account.account_id,
                            account_email: None,
                            owner_account_id,
                            access: ShareAccess::Public,
                            code: None,
                            unconfirmed: None,
                            diagrams_digest,
                        });
                        self.undecline_artifact(artifact_id);
                        self.flush_if_dirty(profile)?;
                        let status = self.project_snapshot(owner.as_ref(), cloud, deps.now_ms())?;
                        events
                            .push(json!({ "event": "artifactSharing", "status": status.clone() }));
                        Ok(Ok(ActionOutcome {
                            response: json!({ "status": status }),
                            events,
                        }))
                    }
                    Err(CloudflarePublishError::Sharing(err)) => {
                        let before_len = self.store.pending_cleanups.len();
                        self.store.pending_cleanups.retain(|c| {
                            !(c.account_id == account.account_id && c.ref_id == allocated)
                        });
                        if self.store.pending_cleanups.len() != before_len {
                            self.dirty = true;
                        }
                        self.flush_if_dirty(profile)?;
                        Ok(Err(err.failure))
                    }
                    Err(CloudflarePublishError::RollbackFailed { worker, cause }) => {
                        if !self
                            .store
                            .pending_cleanups
                            .iter()
                            .any(|c| c.account_id == account.account_id && c.ref_id == worker)
                        {
                            self.store.pending_cleanups.push(PendingCleanup {
                                target: "cloudflare".to_owned(),
                                ref_id: worker,
                                account_id: account.account_id,
                                artifact_id: Some(artifact_id.to_owned()),
                                created_at: deps.now_ms(),
                            });
                            self.dirty = true;
                        }
                        self.flush_if_dirty(profile)?;
                        Ok(Err(cause.failure))
                    }
                }
            }
        }
    }

    /// Replaces the files of an already published artifact on its current target.
    pub fn update_artifact(
        &mut self,
        profile: &Path,
        raw_settings: &Value,
        artifact_id: &str,
        version: u64,
        cancelled: &AtomicBool,
    ) -> Result<Result<ActionOutcome, SharingFailure>, &'static str> {
        let deps = LiveRuntimeDeps::with_hooks(self.hooks.clone());
        self.update_artifact_with(
            profile,
            raw_settings,
            artifact_id,
            version,
            cancelled,
            &deps,
        )
    }

    pub fn update_artifact_with(
        &mut self,
        profile: &Path,
        raw_settings: &Value,
        artifact_id: &str,
        version: u64,
        cancelled: &AtomicBool,
        deps: &dyn RuntimeDeps,
    ) -> Result<Result<ActionOutcome, SharingFailure>, &'static str> {
        self.check_alive(profile, cancelled)?;
        if !is_artifact_id(artifact_id) || version < 1 {
            return Ok(Err(SharingFailure::Failed));
        }
        let cloud = effective_cloud_enabled(raw_settings)?;
        self.ensure_loaded(profile, cloud, deps)?;
        check_sharing_store(profile)?;
        let owner = deps.kettu_account(profile, cloud)?;
        let now = deps.now_ms();
        let mut events = Vec::new();
        if self.sync_kettu_account(owner.as_ref(), now) {
            let status = self.project_snapshot(owner.as_ref(), cloud, now)?;
            events.push(json!({ "event": "artifactSharing", "status": status }));
        }
        let Some(page) = self
            .store
            .published
            .iter()
            .find(|p| p.id == artifact_id && self.is_page_visible(p, owner.as_ref()))
            .cloned()
        else {
            return Ok(Err(SharingFailure::NotFound));
        };
        self.update_page_entry(
            profile,
            raw_settings,
            &page,
            version,
            owner.as_ref(),
            cloud,
            events,
            cancelled,
            deps,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn update_page_entry(
        &mut self,
        profile: &Path,
        raw_settings: &Value,
        page: &PublishedPage,
        version: u64,
        owner: Option<&KettuAccountInfo>,
        cloud: bool,
        mut events: Vec<Value>,
        cancelled: &AtomicBool,
        deps: &dyn RuntimeDeps,
    ) -> Result<Result<ActionOutcome, SharingFailure>, &'static str> {
        let expected = page.identity();
        match page.target {
            SharingTarget::Kettu => {
                if !cloud {
                    return Ok(Err(SharingFailure::SignedOut));
                }
                let Some(kettu_owner) = owner else {
                    return Ok(Err(SharingFailure::SignedOut));
                };
                if kettu_owner.id != page.account_id {
                    return Ok(Err(SharingFailure::OtherAccount));
                }
                let (files, resolved_version, diagrams_digest) = match deps.read_artifact_bundle(
                    profile,
                    raw_settings,
                    &page.id,
                    version,
                    Some(&kettu_owner.id),
                ) {
                    Ok(LocalArtifactBundle::Ready {
                        files,
                        version,
                        diagrams_digest,
                        ..
                    }) => (files, version, diagrams_digest),
                    Ok(LocalArtifactBundle::NotFound) => return Ok(Err(SharingFailure::NotFound)),
                    Ok(LocalArtifactBundle::Unsupported) => {
                        return Ok(Err(SharingFailure::Unavailable));
                    }
                    Err(failure) => return Ok(Err(failure)),
                };
                let ref_id = page.ref_id.clone();
                let res = deps.with_kettu(
                    profile,
                    raw_settings,
                    &kettu_owner.id,
                    cloud,
                    &mut |transport, base, token| {
                        update_page(transport, base, cloud, token, &ref_id, &files, cancelled)
                            .map(|()| Value::Null)
                    },
                );
                match res {
                    Ok(_) => {
                        if let Some(slot) = self
                            .store
                            .published
                            .iter_mut()
                            .find(|p| same_published_page(p, &expected))
                        {
                            slot.version = resolved_version;
                            slot.published_at = deps.now_ms();
                            slot.diagrams_digest = diagrams_digest;
                            self.dirty = true;
                        }
                        self.stale_diagrams.remove(&page.id);
                        let _ = self.list_kettu(
                            profile,
                            raw_settings,
                            kettu_owner,
                            cloud,
                            Some(&page.id),
                            false,
                            cancelled,
                            deps,
                        );
                        self.flush_if_dirty(profile)?;
                        let status = self.project_snapshot(owner, cloud, deps.now_ms())?;
                        events
                            .push(json!({ "event": "artifactSharing", "status": status.clone() }));
                        Ok(Ok(ActionOutcome {
                            response: json!({ "status": status }),
                            events,
                        }))
                    }
                    Err(err) => {
                        if err.failure == SharingFailure::NotFound {
                            self.forget_page(&expected);
                            self.clear_locked(page);
                            self.flush_if_dirty(profile)?;
                        }
                        Ok(Err(err.failure))
                    }
                }
            }
            SharingTarget::Cloudflare => {
                let Some(account) = self.store.account.clone() else {
                    return Ok(Err(SharingFailure::NoAccount));
                };
                if account.account_id != page.account_id {
                    return Ok(Err(SharingFailure::OtherAccount));
                }
                let token = match decrypt_cloudflare_token(&account, deps.cipher()) {
                    Ok(t) => t,
                    Err(failure) => return Ok(Err(failure)),
                };
                let token_str = match token.as_str() {
                    Ok(s) => s,
                    Err(_) => return Ok(Err(SharingFailure::Encryption)),
                };
                let transport = match deps.cloudflare_transport(raw_settings) {
                    Ok(t) => t,
                    Err(err) => return Ok(Err(err.failure)),
                };
                let (files, resolved_version, diagrams_digest) = match deps.read_artifact_bundle(
                    profile,
                    raw_settings,
                    &page.id,
                    version,
                    owner.map(|o| o.id.as_str()),
                ) {
                    Ok(LocalArtifactBundle::Ready {
                        files,
                        version,
                        diagrams_digest,
                        ..
                    }) => (files, version, diagrams_digest),
                    Ok(LocalArtifactBundle::NotFound) => return Ok(Err(SharingFailure::NotFound)),
                    Ok(LocalArtifactBundle::Unsupported) => {
                        return Ok(Err(SharingFailure::Unavailable));
                    }
                    Err(failure) => return Ok(Err(failure)),
                };
                match update_worker(
                    &*transport,
                    token_str,
                    &account.account_id,
                    &page.ref_id,
                    &files,
                    cancelled,
                ) {
                    Ok(()) => {
                        if let Some(slot) = self
                            .store
                            .published
                            .iter_mut()
                            .find(|p| same_published_page(p, &expected))
                        {
                            slot.version = resolved_version;
                            slot.published_at = deps.now_ms();
                            slot.diagrams_digest = diagrams_digest;
                            self.dirty = true;
                        }
                        self.stale_diagrams.remove(&page.id);
                        self.flush_if_dirty(profile)?;
                        let status = self.project_snapshot(owner, cloud, deps.now_ms())?;
                        events
                            .push(json!({ "event": "artifactSharing", "status": status.clone() }));
                        Ok(Ok(ActionOutcome {
                            response: json!({ "status": status }),
                            events,
                        }))
                    }
                    Err(err) => {
                        if err.failure == SharingFailure::NotFound {
                            self.forget_page(&expected);
                            self.flush_if_dirty(profile)?;
                        }
                        Ok(Err(err.failure))
                    }
                }
            }
        }
    }

    /// Reconciles local published state against local artifacts, Kettu pages, and Cloudflare
    /// Workers, matching `Sharing.reconcile()`.
    pub fn reconcile(
        &mut self,
        profile: &Path,
        raw_settings: &Value,
        cancelled: &AtomicBool,
    ) -> Result<Vec<Value>, &'static str> {
        let deps = LiveRuntimeDeps::with_hooks(self.hooks.clone());
        self.reconcile_with(profile, raw_settings, cancelled, &deps)
    }

    pub fn reconcile_with(
        &mut self,
        profile: &Path,
        raw_settings: &Value,
        cancelled: &AtomicBool,
        deps: &dyn RuntimeDeps,
    ) -> Result<Vec<Value>, &'static str> {
        self.check_alive(profile, cancelled)?;
        let cloud = effective_cloud_enabled(raw_settings)?;
        self.ensure_loaded(profile, cloud, deps)?;
        check_sharing_store(profile)?;
        let owner = deps.kettu_account(profile, cloud)?;
        let now = deps.now_ms();
        let mut changed = self.sync_kettu_account(owner.as_ref(), now);

        if self.drain_cloudflare_cleanups(profile, raw_settings, None, cancelled, deps) {
            changed = true;
        }
        if let Some(artifacts) = deps.list_artifacts(profile) {
            let ids: HashSet<String> = artifacts.iter().map(|a| a.id.clone()).collect();
            for brief in &artifacts {
                self.artifact_owners
                    .insert(brief.id.clone(), brief.owner_account_id.clone());
            }
            if let Some(auto) = &mut self.store.auto {
                let before_declined = auto.declined.len();
                auto.declined.retain(|id| ids.contains(id));
                if auto.declined.len() != before_declined {
                    self.dirty = true;
                }
            }
            let before_unanswered = self.store.unanswered.len();
            self.store.unanswered.retain(|u| ids.contains(&u.id));
            if self.store.unanswered.len() != before_unanswered {
                self.dirty = true;
                changed = true;
            }
            let orphan_pages: Vec<PublishedPage> = self
                .store
                .published
                .iter()
                .filter(|p| {
                    !ids.contains(&p.id)
                        && self.is_page_visible(p, owner.as_ref())
                        && !self.is_other_account(p, owner.as_ref())
                        && !(p.target == SharingTarget::Kettu && !cloud)
                })
                .cloned()
                .collect();
            for page in orphan_pages {
                if cancelled.load(Ordering::Acquire) {
                    break;
                }
                if let Ok(Ok(())) = self.unpublish_page_entry(
                    profile,
                    raw_settings,
                    &page,
                    owner.as_ref(),
                    cloud,
                    cancelled,
                    deps,
                ) {
                    self.undecline_artifact(&page.id);
                    changed = true;
                }
            }
        }

        if cloud
            && let Some(acc) = owner.as_ref()
            && self.refresh_kettu(profile, raw_settings, acc, cloud, cancelled, deps)
        {
            changed = true;
        }

        if let Some(account) = self.store.account.clone() {
            let cf_pages: Vec<PublishedPage> = self
                .store
                .published
                .iter()
                .filter(|p| {
                    p.target == SharingTarget::Cloudflare
                        && p.account_id == account.account_id
                        && self.is_page_visible(p, owner.as_ref())
                })
                .cloned()
                .collect();
            if !cf_pages.is_empty()
                && let Ok(token) = decrypt_cloudflare_token(&account, deps.cipher())
                && let Ok(token_str) = token.as_str()
                && let Ok(transport) = deps.cloudflare_transport(raw_settings)
            {
                let refs: Vec<&str> = cf_pages.iter().map(|p| p.ref_id.as_str()).collect();
                if let Ok(existing) = existing_workers(
                    &*transport,
                    token_str,
                    &account.account_id,
                    &refs,
                    cancelled,
                ) {
                    for page in cf_pages {
                        if !existing.contains(&page.ref_id) && self.forget_page(&page.identity()) {
                            changed = true;
                        }
                    }
                }
            }
        }

        if self.refresh_diagrams(profile, owner.as_ref(), deps) {
            changed = true;
        }
        self.flush_if_dirty(profile)?;
        if changed {
            let status = self.project_snapshot(owner.as_ref(), cloud, deps.now_ms())?;
            Ok(vec![
                json!({ "event": "artifactSharing", "status": status }),
            ])
        } else {
            Ok(Vec::new())
        }
    }

    /// Internal Cloudflare token synchronization helper matching `LiveArtifactSharing.syncCloudflare`.
    /// Never accepts plaintext storage and never silently picks an account from a multi-account token.
    pub fn sync_cloudflare_token(
        &mut self,
        profile: &Path,
        raw_settings: &Value,
        op: SyncCloudflareOp<'_>,
        cancelled: &AtomicBool,
    ) -> Result<Option<SecretBytes>, &'static str> {
        let deps = LiveRuntimeDeps::with_hooks(self.hooks.clone());
        self.sync_cloudflare_token_with(profile, raw_settings, op, cancelled, &deps)
    }

    pub fn sync_cloudflare_token_with(
        &mut self,
        profile: &Path,
        raw_settings: &Value,
        op: SyncCloudflareOp<'_>,
        cancelled: &AtomicBool,
        deps: &dyn RuntimeDeps,
    ) -> Result<Option<SecretBytes>, &'static str> {
        self.check_alive(profile, cancelled)?;
        check_sharing_store(profile)?;
        let cipher = deps.cipher();
        if !cipher.available() || cipher.plain_text() {
            return Err(OPERATION_RESTRICTED);
        }
        let cloud = effective_cloud_enabled(raw_settings)?;
        self.ensure_loaded(profile, cloud, deps)?;
        if self.store.account.as_ref().is_some_and(|a| a.plain_text) {
            return Err(REQUEST_FAILED);
        }
        let current = match &self.store.account {
            Some(acc) => Some(decrypt_cloudflare_token(acc, cipher).map_err(|_| CONFLICT)?),
            None => None,
        };
        match op {
            SyncCloudflareOp::Read => Ok(current),
            SyncCloudflareOp::Remove => {
                if current.is_some() {
                    self.choices = None;
                    self.store.account = None;
                    self.dirty = true;
                    self.flush_if_dirty(profile)?;
                }
                Ok(None)
            }
            SyncCloudflareOp::Set(raw_token) => {
                let token = raw_token.trim();
                if !is_cloudflare_token(token) {
                    return Err(REQUEST_FAILED);
                }
                if let Some(cur) = current
                    && cur.as_str().ok() == Some(token)
                {
                    return Ok(Some(cur));
                }
                let transport = deps
                    .cloudflare_transport(raw_settings)
                    .map_err(|_| REQUEST_FAILED)?;
                let (account_id, subdomain) = if let Some(existing) = &self.store.account {
                    let sub =
                        account_subdomain(&*transport, token, &existing.account_id, cancelled)
                            .map_err(|_| REQUEST_FAILED)?
                            .ok_or(REQUEST_FAILED)?;
                    (existing.account_id.clone(), sub)
                } else {
                    let mut accounts =
                        find_accounts(&*transport, token, cancelled).map_err(|_| REQUEST_FAILED)?;
                    if accounts.len() > 1 {
                        return Err(CONFLICT);
                    }
                    let only = accounts.pop().ok_or(REQUEST_FAILED)?;
                    let sub = only.subdomain.ok_or(REQUEST_FAILED)?;
                    (only.id, sub)
                };
                self.check_alive(profile, cancelled)?;
                let encrypted =
                    encrypt_cloudflare_token(token, cipher).map_err(|_| REQUEST_FAILED)?;
                self.choices = None;
                self.store.account = Some(StoredAccount {
                    account_id,
                    subdomain,
                    token: encrypted,
                    plain_text: false,
                });
                self.dirty = true;
                self.flush_if_dirty(profile)?;
                Ok(Some(SecretBytes::new(token.as_bytes().to_vec())))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn unpublish_page_entry(
        &mut self,
        profile: &Path,
        raw_settings: &Value,
        page: &PublishedPage,
        owner: Option<&KettuAccountInfo>,
        cloud: bool,
        cancelled: &AtomicBool,
        deps: &dyn RuntimeDeps,
    ) -> Result<Result<(), SharingFailure>, &'static str> {
        let expected = page.identity();
        match page.target {
            SharingTarget::Cloudflare => {
                let Some(account) = self.store.account.clone() else {
                    return Ok(Err(SharingFailure::NoAccount));
                };
                if account.account_id != page.account_id {
                    return Ok(Err(SharingFailure::OtherAccount));
                }
                let token = match decrypt_cloudflare_token(&account, deps.cipher()) {
                    Ok(t) => t,
                    Err(failure) => return Ok(Err(failure)),
                };
                let token_str = match token.as_str() {
                    Ok(s) => s,
                    Err(_) => return Ok(Err(SharingFailure::Encryption)),
                };
                let transport = match deps.cloudflare_transport(raw_settings) {
                    Ok(t) => t,
                    Err(err) => return Ok(Err(err.failure)),
                };
                if let Err(err) = unpublish_worker(
                    &*transport,
                    token_str,
                    &account.account_id,
                    &page.ref_id,
                    cancelled,
                ) {
                    return Ok(Err(err.failure));
                }
                self.forget_page(&expected);
                self.decline_artifact(&page.id, owner, deps.now_ms());
                Ok(Ok(()))
            }
            SharingTarget::Kettu => {
                let Some(kettu_owner) = owner else {
                    return Ok(Err(SharingFailure::SignedOut));
                };
                if kettu_owner.id != page.account_id {
                    return Ok(Err(SharingFailure::OtherAccount));
                }
                let prev_unconfirmed = page.unconfirmed;
                self.set_page_unconfirmed(&expected, Some(page.shown_access()));
                self.flush_if_dirty(profile)?;

                let page_ref = page.ref_id.clone();
                let res = deps.with_kettu(
                    profile,
                    raw_settings,
                    &kettu_owner.id,
                    cloud,
                    &mut |transport, base, token| {
                        unpublish_page(transport, base, cloud, token, &page_ref, cancelled)
                            .map(|()| Value::Null)
                    },
                );
                match res {
                    Ok(_) => {
                        self.forget_page(&expected);
                        self.clear_locked(page);
                        self.decline_artifact(&page.id, Some(kettu_owner), deps.now_ms());
                        let _ = self.list_kettu(
                            profile,
                            raw_settings,
                            kettu_owner,
                            cloud,
                            Some(&page.id),
                            false,
                            cancelled,
                            deps,
                        );
                        self.schedule_auto_at(deps.now_ms(), AUTO_SETTLE_MS);
                        Ok(Ok(()))
                    }
                    Err(err) => {
                        if err.uncertain || err.failure == SharingFailure::NotFound {
                            let _ = self.list_kettu(
                                profile,
                                raw_settings,
                                kettu_owner,
                                cloud,
                                Some(&page.id),
                                true,
                                cancelled,
                                deps,
                            );
                            let still_here = self
                                .store
                                .published
                                .iter()
                                .any(|p| same_published_page(p, &expected));
                            if !still_here {
                                self.clear_locked(page);
                                self.decline_artifact(&page.id, Some(kettu_owner), deps.now_ms());
                                self.schedule_auto_at(deps.now_ms(), AUTO_SETTLE_MS);
                                return Ok(Ok(()));
                            }
                        } else {
                            self.set_page_unconfirmed(&expected, prev_unconfirmed);
                        }
                        Ok(Err(err.failure))
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run_auto_step(
        &mut self,
        profile: &Path,
        raw_settings: &Value,
        step: &AutoStep,
        owner: &KettuAccountInfo,
        cloud: bool,
        cancelled: &AtomicBool,
        deps: &dyn RuntimeDeps,
    ) -> Result<bool, SharingFailure> {
        let now = deps.now_ms();
        let auto = self.auto_state(Some(owner), now);
        if !auto.enabled || !auto.confirmed {
            return Ok(false);
        }
        if let Some(existing) = self
            .store
            .published
            .iter()
            .find(|p| p.id == step.id())
            .cloned()
        {
            if existing.target != SharingTarget::Kettu || existing.account_id != owner.id {
                self.skipped.remove(step.id());
                return Ok(false);
            }
            if existing.version >= step.version() && !needs_diagram_update(&existing, step) {
                self.skipped.remove(step.id());
                return Ok(false);
            }
            let (files, version, diagrams_digest) = match deps.read_artifact_bundle(
                profile,
                raw_settings,
                step.id(),
                step.version(),
                Some(&owner.id),
            ) {
                Ok(LocalArtifactBundle::Ready {
                    files,
                    version,
                    diagrams_digest,
                    ..
                }) => (files, version, diagrams_digest),
                Ok(LocalArtifactBundle::NotFound) => return Err(SharingFailure::NotFound),
                Ok(LocalArtifactBundle::Unsupported) => return Err(SharingFailure::Unavailable),
                Err(failure) => return Err(failure),
            };
            let ref_id = existing.ref_id.clone();
            let res = deps.with_kettu(
                profile,
                raw_settings,
                &owner.id,
                cloud,
                &mut |transport, base, token| {
                    update_page(transport, base, cloud, token, &ref_id, &files, cancelled)
                        .map(|()| Value::Null)
                },
            );
            match res {
                Ok(_) => {
                    let expected = existing.identity();
                    if let Some(slot) = self
                        .store
                        .published
                        .iter_mut()
                        .find(|p| same_published_page(p, &expected))
                    {
                        slot.version = version;
                        slot.published_at = deps.now_ms();
                        slot.diagrams_digest = diagrams_digest;
                        self.dirty = true;
                    }
                    self.stale_diagrams.remove(step.id());
                    let _ = self.list_kettu(
                        profile,
                        raw_settings,
                        owner,
                        cloud,
                        Some(step.id()),
                        false,
                        cancelled,
                        deps,
                    );
                    return Ok(true);
                }
                Err(err) => {
                    if err.failure == SharingFailure::NotFound {
                        let expected = existing.identity();
                        self.forget_page(&expected);
                        self.clear_locked(&existing);
                    }
                    return Err(err.failure);
                }
            }
        }
        if matches!(step, AutoStep::Update { .. }) || auto.declined.iter().any(|d| d == step.id()) {
            return Ok(false);
        }
        if let Some(sent) = self
            .store
            .unanswered
            .iter()
            .find(|u| u.id == step.id())
            .cloned()
        {
            if sent.unmatched == Some(true) || sent.account_id != owner.id {
                return Ok(false);
            }
            let _ = self.list_kettu(
                profile,
                raw_settings,
                owner,
                cloud,
                Some(step.id()),
                true,
                cancelled,
                deps,
            );
            if self.store.published.iter().any(|p| p.id == step.id()) {
                return Ok(true);
            }
            if self.store.unanswered.iter().any(|u| u.id == step.id()) {
                return Err(SharingFailure::Network);
            }
        }

        let (files, version, diagrams_digest) = match deps.read_artifact_bundle(
            profile,
            raw_settings,
            step.id(),
            step.version(),
            Some(&owner.id),
        ) {
            Ok(LocalArtifactBundle::Ready {
                files,
                version,
                diagrams_digest,
                ..
            }) => (files, version, diagrams_digest),
            Ok(LocalArtifactBundle::NotFound) => return Err(SharingFailure::NotFound),
            Ok(LocalArtifactBundle::Unsupported) => return Err(SharingFailure::Unavailable),
            Err(failure) => return Err(failure),
        };
        let publish_id = random_uuid_v4().map_err(|_| SharingFailure::Failed)?;
        let total_bytes: u64 = files.iter().map(|f| f.bytes.len() as u64).sum();
        let before = self
            .listed
            .as_ref()
            .filter(|l| l.account_id == owner.id)
            .map(|l| l.pages.iter().map(|p| p.id.clone()).collect());
        let sent = UnansweredPublish {
            id: step.id().to_owned(),
            publish_id: publish_id.clone(),
            account_id: owner.id.clone(),
            account_email: Some(owner.email.clone()),
            version,
            sent_at: deps.now_ms(),
            access: ShareAccess::Private,
            bytes: total_bytes,
            before,
            unmatched: None,
            diagrams_digest: diagrams_digest.clone(),
        };
        self.set_unanswered(sent.clone());
        let _ = self.flush_if_dirty(profile);

        let res = deps.with_kettu(
            profile,
            raw_settings,
            &owner.id,
            cloud,
            &mut |transport, base, token| {
                let published = publish_page(
                    transport,
                    base,
                    cloud,
                    token,
                    &files,
                    ShareAccess::Private,
                    None,
                    Some(&publish_id),
                    cancelled,
                )?;
                Ok(json!({
                    "url": published.url,
                    "ref": published.ref_id,
                    "access": published.access.as_str(),
                    "code": published.code,
                }))
            },
        );
        match res {
            Ok(val) => {
                let url = val["url"].as_str().unwrap_or_default().to_owned();
                let ref_id = val["ref"].as_str().unwrap_or_default().to_owned();
                let access = val["access"]
                    .as_str()
                    .and_then(ShareAccess::parse)
                    .unwrap_or(ShareAccess::Private);
                let code = val["code"].as_str().map(str::to_owned);
                self.artifact_owners
                    .insert(step.id().to_owned(), Some(owner.id.clone()));
                deps.claim_owner(profile, step.id(), &owner.id);
                self.put_page(PublishedPage {
                    id: step.id().to_owned(),
                    target: SharingTarget::Kettu,
                    ref_id,
                    url,
                    version,
                    published_at: deps.now_ms(),
                    account_id: owner.id.clone(),
                    account_email: Some(owner.email.clone()),
                    owner_account_id: None,
                    access,
                    code,
                    unconfirmed: None,
                    diagrams_digest,
                });
                let _ = self.list_kettu(
                    profile,
                    raw_settings,
                    owner,
                    cloud,
                    Some(step.id()),
                    false,
                    cancelled,
                    deps,
                );
                Ok(true)
            }
            Err(err) => {
                if !err.uncertain {
                    self.drop_unanswered(&publish_id);
                    return Err(err.failure);
                }
                self.lost_at.insert(publish_id, deps.now_ms());
                let _ = self.list_kettu(
                    profile,
                    raw_settings,
                    owner,
                    cloud,
                    Some(step.id()),
                    true,
                    cancelled,
                    deps,
                );
                if self.store.published.iter().any(|p| p.id == step.id()) {
                    return Ok(true);
                }
                Err(err.failure)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn refresh_kettu(
        &mut self,
        profile: &Path,
        raw_settings: &Value,
        owner: &KettuAccountInfo,
        cloud: bool,
        cancelled: &AtomicBool,
        deps: &dyn RuntimeDeps,
    ) -> bool {
        let before_unreached = self.kettu_unreached;
        let changed = self
            .list_kettu(
                profile,
                raw_settings,
                owner,
                cloud,
                None,
                false,
                cancelled,
                deps,
            )
            .unwrap_or(false);
        changed || self.kettu_unreached != before_unreached
    }

    #[allow(clippy::too_many_arguments)]
    fn list_kettu(
        &mut self,
        profile: &Path,
        raw_settings: &Value,
        owner: &KettuAccountInfo,
        cloud: bool,
        active_artifact_id: Option<&str>,
        settling: bool,
        cancelled: &AtomicBool,
        deps: &dyn RuntimeDeps,
    ) -> Result<bool, SharingError> {
        let started = deps.now_ms();
        let timeout_ms = if settling {
            SETTLE_TIMEOUT_MS
        } else {
            METADATA_TIMEOUT_MS
        };
        let mut parsed_result: Option<kettu::KettuPages> = None;
        let call_res = deps.with_kettu(
            profile,
            raw_settings,
            &owner.id,
            cloud,
            &mut |transport, base, token| {
                let listed = list_pages(transport, base, cloud, token, timeout_ms, cancelled)?;
                parsed_result = Some(listed);
                Ok(Value::Null)
            },
        );
        if let Err(err) = call_res {
            self.kettu_unreached = true;
            return Err(err);
        }
        self.kettu_unreached = false;
        let Some(listed) = parsed_result else {
            return Ok(false);
        };

        let mut changed = false;
        let before_storage = self.storage.clone();
        self.storage = Some(StorageUsage {
            account_id: owner.id.clone(),
            used: listed.used,
            limit: listed.limit,
        });
        if let Some(prev) = &before_storage
            && prev.account_id == owner.id
            && listed.limit.saturating_sub(listed.used) > prev.limit.saturating_sub(prev.used)
        {
            self.skipped
                .retain(|_, entry| entry.reason != Some(AutoBlock::StorageFull));
            self.schedule_auto_at(deps.now_ms(), AUTO_SETTLE_MS);
        }
        if before_storage.as_ref().is_none_or(|b| {
            b.account_id != owner.id || b.used != listed.used || b.limit != listed.limit
        }) {
            changed = true;
        }
        self.listed = Some(ListedPages {
            account_id: owner.id.clone(),
            pages: listed.pages.clone(),
        });

        let by_ref: HashMap<&str, &KettuPage> =
            listed.pages.iter().map(|p| (p.id.as_str(), p)).collect();
        let mine: Vec<PublishedPage> = self
            .store
            .published
            .iter()
            .filter(|p| p.target == SharingTarget::Kettu && p.account_id == owner.id)
            .cloned()
            .collect();
        for page in mine {
            let expected = page.identity();
            match by_ref.get(page.ref_id.as_str()) {
                None => {
                    let fresh = if active_artifact_id == Some(page.id.as_str()) {
                        !settling
                    } else {
                        page.published_at >= started
                    };
                    if fresh {
                        continue;
                    }
                    if self.forget_page(&expected) {
                        self.clear_locked(&page);
                        changed = true;
                    }
                }
                Some(entry) => {
                    if entry.url != page.url
                        || entry.access != page.access
                        || entry.code != page.code
                        || page.unconfirmed.is_some()
                    {
                        if let Some(slot) = self
                            .store
                            .published
                            .iter_mut()
                            .find(|p| same_published_page(p, &expected))
                        {
                            slot.url = entry.url.clone();
                            slot.access = entry.access;
                            slot.code = entry.code.clone();
                            slot.unconfirmed = None;
                            self.dirty = true;
                            changed = true;
                        }
                    }
                    let key = (page.account_id.clone(), page.ref_id.clone());
                    let locked = entry.access == ShareAccess::Code && entry.code_locked;
                    if locked != self.locked.contains(&key) {
                        if locked {
                            self.locked.insert(key);
                        } else {
                            self.locked.remove(&key);
                        }
                        changed = true;
                    }
                }
            }
        }
        if self.settle_unanswered(profile, &owner.id, &listed.pages, started, deps) {
            changed = true;
        }
        Ok(changed)
    }

    fn settle_unanswered(
        &mut self,
        profile: &Path,
        account_id: &str,
        pages: &[KettuPage],
        started: u64,
        deps: &dyn RuntimeDeps,
    ) -> bool {
        let all: Vec<UnansweredPublish> = self
            .store
            .unanswered
            .iter()
            .filter(|u| u.account_id == account_id)
            .cloned()
            .collect();
        if all.is_empty() {
            return false;
        }
        let artifacts = deps.list_artifacts(profile);
        let existing_ids: HashSet<String> = artifacts
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .map(|a| a.id.clone())
            .collect();
        let mut changed = false;
        for sent in &all {
            let linked: HashSet<String> = self
                .store
                .published
                .iter()
                .filter(|p| p.target == SharingTarget::Kettu && p.account_id == account_id)
                .map(|p| p.ref_id.clone())
                .collect();
            let others: Vec<UnansweredPublish> = all
                .iter()
                .filter(|o| o.publish_id != sent.publish_id)
                .cloned()
                .collect();
            let found = find_published(sent, pages, &linked, &others);
            let lost = self.lost_at.get(&sent.publish_id).copied().unwrap_or(0);
            let settled = started.saturating_sub(lost) >= SETTLED_AFTER_MS;
            match found {
                UnansweredFinding::Found(page) => {
                    if artifacts.is_none() {
                        continue;
                    }
                    if existing_ids.contains(&sent.id) {
                        self.artifact_owners
                            .insert(sent.id.clone(), Some(sent.account_id.clone()));
                        deps.claim_owner(profile, &sent.id, &sent.account_id);
                        self.put_page(PublishedPage {
                            id: sent.id.clone(),
                            target: SharingTarget::Kettu,
                            ref_id: page.id.clone(),
                            url: page.url.clone(),
                            version: sent.version,
                            published_at: sent.sent_at,
                            account_id: sent.account_id.clone(),
                            account_email: sent.account_email.clone(),
                            owner_account_id: None,
                            access: page.access,
                            code: page.code.clone(),
                            unconfirmed: None,
                            diagrams_digest: sent.diagrams_digest.clone(),
                        });
                        self.skipped.remove(&sent.id);
                    } else {
                        self.drop_unanswered(&sent.publish_id);
                    }
                    changed = true;
                }
                UnansweredFinding::Unclear if settled && sent.unmatched != Some(true) => {
                    let mut updated = sent.clone();
                    updated.unmatched = Some(true);
                    self.set_unanswered(updated);
                    changed = true;
                }
                UnansweredFinding::Absent if settled => {
                    self.drop_unanswered(&sent.publish_id);
                    self.schedule_auto_at(deps.now_ms(), AUTO_SETTLE_MS);
                    changed = true;
                }
                _ => {}
            }
        }
        changed
    }

    fn drain_cloudflare_cleanups(
        &mut self,
        _profile: &Path,
        raw_settings: &Value,
        filter_account: Option<&str>,
        cancelled: &AtomicBool,
        deps: &dyn RuntimeDeps,
    ) -> bool {
        let Some(account) = self.store.account.clone() else {
            return false;
        };
        if let Some(expected) = filter_account
            && account.account_id != expected
        {
            return false;
        }
        let pending: Vec<String> = self
            .store
            .pending_cleanups
            .iter()
            .filter(|c| c.account_id == account.account_id)
            .map(|c| c.ref_id.clone())
            .collect();
        if pending.is_empty() {
            return false;
        }
        let Ok(token) = decrypt_cloudflare_token(&account, deps.cipher()) else {
            return false;
        };
        let Ok(token_str) = token.as_str() else {
            return false;
        };
        let Ok(transport) = deps.cloudflare_transport(raw_settings) else {
            return false;
        };
        let mut changed = false;
        for worker_ref in pending {
            if cancelled.load(Ordering::Acquire) {
                break;
            }
            if unpublish_worker(
                &*transport,
                token_str,
                &account.account_id,
                &worker_ref,
                cancelled,
            )
            .is_ok()
            {
                self.store
                    .pending_cleanups
                    .retain(|c| !(c.account_id == account.account_id && c.ref_id == worker_ref));
                self.dirty = true;
                changed = true;
            }
        }
        changed
    }

    fn check_alive(&self, profile: &Path, cancelled: &AtomicBool) -> Result<(), &'static str> {
        if self.closed || cancelled.load(Ordering::Acquire) || !profile.is_absolute() {
            return Err(OPERATION_RESTRICTED);
        }
        Ok(())
    }

    fn ensure_loaded(
        &mut self,
        profile: &Path,
        cloud: bool,
        deps: &dyn RuntimeDeps,
    ) -> Result<(), &'static str> {
        if self.loaded {
            return Ok(());
        }
        let loaded = load_sharing_file(profile)?;
        let owner = deps.kettu_account(profile, cloud)?;
        let now = deps.now_ms();
        self.store = loaded;
        self.kettu_seen = owner.as_ref().map(|o| o.id.clone());
        for sent in &self.store.unanswered {
            self.lost_at.insert(sent.publish_id.clone(), now);
        }
        let _ = self.auto_state(owner.as_ref(), now);
        self.loaded = true;
        Ok(())
    }

    fn flush_if_dirty(&mut self, profile: &Path) -> Result<(), &'static str> {
        if !self.dirty {
            return Ok(());
        }
        save_sharing_file(profile, &self.store)?;
        self.dirty = false;
        Ok(())
    }

    fn auto_state(&mut self, owner: Option<&KettuAccountInfo>, now: u64) -> AutoState {
        if let Some(existing) = &self.store.auto
            && (!existing.enabled || existing.confirmed || existing.chosen)
        {
            return existing.clone();
        }
        let started = match &self.store.auto {
            Some(existing) => AutoState {
                enabled: false,
                ..existing.clone()
            },
            None => AutoState {
                enabled: false,
                confirmed: false,
                chosen: false,
                since: owner.map(|_| now),
                account_id: owner.map(|o| o.id.clone()),
                declined: Vec::new(),
            },
        };
        self.store.auto = Some(started.clone());
        self.dirty = true;
        started
    }

    fn is_auto_notice(&mut self, owner: Option<&KettuAccountInfo>, now: u64) -> bool {
        let auto = self.auto_state(owner, now);
        auto.enabled && !auto.confirmed && self.auto_held
    }

    /// Re-checks live embedded diagram fingerprints for all visible published pages that
    /// store a `diagrams_digest` (ignoring legacy pages without one). Mirrors
    /// `DiagramStaleness.refresh()` in `src/host-services/sharing/diagram-staleness.ts`.
    fn refresh_diagrams(
        &mut self,
        profile: &Path,
        owner: Option<&KettuAccountInfo>,
        deps: &dyn RuntimeDeps,
    ) -> bool {
        let tracked: Vec<(String, u64, String)> = self
            .store
            .published
            .iter()
            .filter(|page| self.is_page_visible(page, owner))
            .filter_map(|page| {
                page.diagrams_digest
                    .as_ref()
                    .map(|digest| (page.id.clone(), page.version, digest.clone()))
            })
            .collect();
        let tracked_ids: HashSet<&str> = tracked.iter().map(|(id, _, _)| id.as_str()).collect();
        let before_len = self.stale_diagrams.len();
        self.stale_diagrams
            .retain(|id, _| tracked_ids.contains(id.as_str()));
        let mut changed = self.stale_diagrams.len() != before_len;

        if tracked.is_empty() {
            return changed;
        }
        let active_id = owner.map(|o| o.id.as_str());
        for (id, version, stored_digest) in tracked {
            let Ok(Some(resolved)) =
                deps.resolve_embedded_diagrams(profile, &id, version, active_id)
            else {
                continue;
            };
            let live_digest = resolved.digest;
            if live_digest == stored_digest {
                if self.stale_diagrams.remove(&id).is_some() {
                    changed = true;
                }
                continue;
            }
            let was_changed = self
                .stale_diagrams
                .get(&id)
                .is_some_and(|prev| prev.digest != stored_digest);
            if self
                .stale_diagrams
                .get(&id)
                .is_none_or(|prev| prev.digest != live_digest)
            {
                self.stale_diagrams.insert(
                    id,
                    StaleDiagramEntry {
                        digest: live_digest,
                        changed_at: deps.now_ms(),
                    },
                );
                if !was_changed {
                    changed = true;
                }
            }
        }
        changed
    }

    fn sync_kettu_account(&mut self, owner: Option<&KettuAccountInfo>, now: u64) -> bool {
        let id = owner.map(|o| o.id.as_str());
        if self.kettu_seen.as_deref() == id {
            return false;
        }
        self.kettu_seen = id.map(str::to_owned);
        self.storage = None;
        self.listed = None;
        self.kettu_unreached = false;
        self.skipped.clear();
        self.stale_diagrams.clear();
        self.auto_held = false;
        if self.consent.as_ref().map(|c| c.owner.as_str()) != id {
            self.consent = None;
        }
        let auto = self.auto_state(owner, now);
        match id {
            None => {
                if auto.since.is_some() {
                    self.store.auto = Some(AutoState {
                        since: None,
                        ..auto
                    });
                    self.dirty = true;
                }
            }
            Some(acct_id) => {
                if auto.since.is_none() || auto.account_id.as_deref() != Some(acct_id) {
                    self.store.auto = Some(AutoState {
                        since: Some(now),
                        account_id: Some(acct_id.to_owned()),
                        ..auto
                    });
                    self.dirty = true;
                }
            }
        }
        true
    }

    fn page_owner<'a>(&'a self, page: &'a PublishedPage) -> Option<&'a str> {
        if page.target == SharingTarget::Kettu {
            return Some(page.account_id.as_str());
        }
        if let Some(cached) = self.artifact_owners.get(&page.id) {
            return cached.as_deref();
        }
        page.owner_account_id.as_deref()
    }

    fn is_page_visible(
        &self,
        page: &PublishedPage,
        kettu_owner: Option<&KettuAccountInfo>,
    ) -> bool {
        match self.page_owner(page) {
            None => true,
            Some(owner) => kettu_owner.is_some_and(|cur| cur.id == owner),
        }
    }

    fn is_other_account(
        &self,
        page: &PublishedPage,
        kettu_owner: Option<&KettuAccountInfo>,
    ) -> bool {
        let active = match page.target {
            SharingTarget::Kettu => kettu_owner.map(|o| o.id.as_str()),
            SharingTarget::Cloudflare => self.store.account.as_ref().map(|a| a.account_id.as_str()),
        };
        active != Some(page.account_id.as_str())
    }

    fn find_visible_page_by_key(
        &self,
        key: &str,
        kettu_owner: Option<&KettuAccountInfo>,
    ) -> Option<(PublishedPage, bool)> {
        for page in &self.store.published {
            if !self.is_page_visible(page, kettu_owner) {
                continue;
            }
            let other = self.is_other_account(page, kettu_owner);
            let k = page_key(
                &page.id,
                page.published_at,
                page.target,
                &page.url,
                page.version,
                other,
            );
            if k == key {
                return Some((page.clone(), other));
            }
        }
        None
    }

    /// Projects the wire status matching `sharingSnapshot()` + `project()` in `live-artifact-sharing.ts`.
    fn project_snapshot(
        &mut self,
        owner: Option<&KettuAccountInfo>,
        cloud: bool,
        now: u64,
    ) -> Result<Value, &'static str> {
        let auto = self.auto_state(owner, now);
        let signed_in = owner.is_some();
        let storage = owner
            .and_then(|o| self.storage.as_ref().filter(|s| s.account_id == o.id))
            .map(|s| json!({ "used": s.used, "limit": s.limit }))
            .unwrap_or(Value::Null);
        let notice = auto.enabled && !auto.confirmed && self.auto_held;
        let blocked_full = self
            .skipped
            .values()
            .filter(|e| e.reason == Some(AutoBlock::StorageFull))
            .count();
        let blocked_large = self
            .skipped
            .values()
            .filter(|e| e.reason == Some(AutoBlock::PageTooLarge))
            .count();
        let cloudflare = self.store.account.as_ref().map(|acc| {
            json!({
                "subdomain": wire_subdomain(Some(&acc.subdomain)),
                "plainText": acc.plain_text,
            })
        });
        let mut published = Vec::new();
        for page in &self.store.published {
            if !self.is_page_visible(page, owner) {
                continue;
            }
            let other_account = self.is_other_account(page, owner);
            let url = wire_address(&page.url)?;
            let key = page_key(
                &page.id,
                page.published_at,
                page.target,
                &page.url,
                page.version,
                other_account,
            );
            published.push(json!({
                "key": key,
                "artifactDigest": artifact_digest(&page.id),
                "url": url,
                "target": page.target.as_str(),
                "version": page.version,
                "publishedAt": page.published_at,
                "otherAccount": other_account,
            }));
        }

        let mut map = Map::new();
        map.insert("signedIn".into(), json!(signed_in));
        map.insert("storage".into(), storage);
        map.insert("enabled".into(), json!(auto.enabled));
        map.insert("notice".into(), json!(notice));
        map.insert("blockedFull".into(), json!(blocked_full));
        map.insert("blockedLarge".into(), json!(blocked_large));
        map.insert("cloudflare".into(), cloudflare.unwrap_or(Value::Null));
        map.insert("published".into(), Value::Array(published));

        if let Some(acc) = owner
            && cloud
            && notice
            && auto.enabled
            && signed_in
        {
            let needs_new = self
                .consent
                .as_ref()
                .is_none_or(|c| c.owner != acc.id || c.expires <= now);
            if needs_new {
                self.consent = Some(ConsentApproval {
                    owner: acc.id.clone(),
                    approval: random_uuid_v4()?,
                    expires: now.saturating_add(CONSENT_TTL_MS),
                });
            }
            if let Some(c) = &self.consent {
                map.insert("approval".into(), json!(c.approval));
            }
        } else {
            self.consent = None;
        }
        Ok(Value::Object(map))
    }

    fn schedule_auto_at(&mut self, now: u64, delay_ms: u64) {
        let due = now.saturating_add(delay_ms);
        if self.auto_due.is_some_and(|cur| cur <= due) {
            return;
        }
        self.auto_due = Some(due);
    }

    fn is_step_skipped(&self, step: &AutoStep) -> bool {
        let Some(entry) = self.skipped.get(step.id()) else {
            return false;
        };
        if entry.version < step.version() {
            return false;
        }
        match step.diagrams_digest() {
            None => true,
            Some(digest) => entry.diagrams_digest.as_deref() == Some(digest),
        }
    }

    fn record_auto_failure(&mut self, step: &AutoStep, failure: SharingFailure) -> Option<u64> {
        match failure {
            SharingFailure::RateLimited => Some(AUTO_LIMITED_RETRY_MS),
            SharingFailure::Network | SharingFailure::Unavailable => Some(AUTO_OFFLINE_RETRY_MS),
            SharingFailure::SignedOut | SharingFailure::OtherAccount => None,
            _ => {
                let reason = match failure {
                    SharingFailure::StorageFull => Some(AutoBlock::StorageFull),
                    SharingFailure::PageTooLarge => Some(AutoBlock::PageTooLarge),
                    _ => None,
                };
                self.skipped.insert(
                    step.id().to_owned(),
                    SkippedEntry {
                        version: step.version(),
                        diagrams_digest: step.diagrams_digest().map(str::to_owned),
                        reason,
                    },
                );
                None
            }
        }
    }

    fn auto_status_key(&self) -> (bool, Vec<(String, Option<AutoBlock>)>) {
        let mut items: Vec<(String, Option<AutoBlock>)> = self
            .skipped
            .iter()
            .map(|(k, v)| (k.clone(), v.reason))
            .collect();
        items.sort_by(|a, b| a.0.cmp(&b.0));
        (self.auto_held, items)
    }

    fn put_page(&mut self, page: PublishedPage) {
        self.stale_diagrams.remove(&page.id);
        self.store.published.retain(|p| p.id != page.id);
        if page.target == SharingTarget::Cloudflare {
            self.store
                .pending_cleanups
                .retain(|c| !(c.account_id == page.account_id && c.ref_id == page.ref_id));
        }
        self.store.unanswered.retain(|u| u.id != page.id);
        self.store.published.push(page);
        self.dirty = true;
    }

    fn forget_page(&mut self, expected: &store::PublishedPageRef) -> bool {
        let before = self.store.published.len();
        self.store
            .published
            .retain(|p| !same_published_page(p, expected));
        let removed = self.store.published.len() != before;
        if removed {
            self.stale_diagrams.remove(&expected.id);
            self.dirty = true;
        }
        removed
    }

    fn set_page_unconfirmed(
        &mut self,
        expected: &store::PublishedPageRef,
        unconfirmed: Option<ShareAccess>,
    ) {
        if let Some(slot) = self
            .store
            .published
            .iter_mut()
            .find(|p| same_published_page(p, expected))
        {
            slot.unconfirmed = unconfirmed;
            self.dirty = true;
        }
    }

    fn clear_locked(&mut self, page: &PublishedPage) {
        if page.target != SharingTarget::Kettu {
            return;
        }
        self.locked
            .remove(&(page.account_id.clone(), page.ref_id.clone()));
        if let Some(listed) = &mut self.listed
            && listed.account_id == page.account_id
        {
            listed.pages.retain(|p| p.id != page.ref_id);
        }
    }

    fn decline_artifact(&mut self, id: &str, owner: Option<&KettuAccountInfo>, now: u64) {
        let mut auto = self.auto_state(owner, now);
        if !auto.declined.iter().any(|d| d == id) {
            auto.declined.push(id.to_owned());
            self.store.auto = Some(auto);
            self.dirty = true;
        }
    }

    fn undecline_artifact(&mut self, id: &str) {
        if let Some(auto) = &mut self.store.auto {
            let before = auto.declined.len();
            auto.declined.retain(|d| d != id);
            if auto.declined.len() != before {
                self.dirty = true;
            }
        }
    }

    fn set_unanswered(&mut self, entry: UnansweredPublish) {
        self.store.unanswered.retain(|u| u.id != entry.id);
        self.store.unanswered.push(entry);
        self.dirty = true;
    }

    fn drop_unanswered(&mut self, publish_id: &str) {
        let before = self.store.unanswered.len();
        self.store.unanswered.retain(|u| u.publish_id != publish_id);
        if self.store.unanswered.len() != before {
            self.dirty = true;
        }
    }
}

fn only_fields(obj: &Map<String, Value>, allowed: &[&str]) -> Result<(), &'static str> {
    if obj
        .keys()
        .any(|k| k != "action" && !allowed.contains(&k.as_str()))
    {
        return Err(UNEXPECTED_FIELD);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicU64;

    use cloudflare::RawHttpResponse;
    use kettu::{KettuHttpResponse, KettuRequestSpec};

    const TEST_TOKEN: &str = "abc-ExampleOnly-1234567890";
    const KEY_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const KEY_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const ART_ID: &str = "art_AAAAAAAAAAAAAAAAAAAAAAAAAA";

    struct MockCipher {
        enabled: AtomicBool,
    }

    impl CredentialCipher for MockCipher {
        fn available(&self) -> bool {
            self.enabled.load(Ordering::Acquire)
        }
        fn encrypt(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
            if !self.available() {
                return Err(OPERATION_RESTRICTED);
            }
            Ok(plaintext.iter().rev().copied().collect())
        }
        fn decrypt(&self, ciphertext: &[u8]) -> Result<Vec<u8>, &'static str> {
            if !self.available() {
                return Err(OPERATION_RESTRICTED);
            }
            Ok(ciphertext.iter().rev().copied().collect())
        }
    }

    struct MockClipboard {
        copied: Mutex<Vec<String>>,
    }

    impl ClipboardCopy for MockClipboard {
        fn copy(&self, text: &str, _cancelled: &AtomicBool) -> Result<(), &'static str> {
            self.copied.lock().unwrap().push(text.to_owned());
            Ok(())
        }
    }

    struct MockCloudflare {
        calls: Mutex<Vec<(String, String)>>,
    }

    impl CloudflareTransport for MockCloudflare {
        fn request(
            &self,
            method: &str,
            url: &str,
            token: &str,
            _cancelled: &AtomicBool,
        ) -> Result<RawHttpResponse, SharingError> {
            assert!(!url.contains(token));
            self.calls
                .lock()
                .unwrap()
                .push((method.to_owned(), url.to_owned()));
            let body = if method == "DELETE" {
                json!({ "success": true, "result": {} })
            } else if url.contains("/workers/subdomain") {
                let sub = if url.contains(KEY_A) { "alpha" } else { "beta" };
                json!({ "success": true, "result": { "subdomain": sub } })
            } else {
                json!({
                    "success": true,
                    "result": [
                        { "name": "A", "id": KEY_A },
                        { "name": "B", "id": KEY_B }
                    ]
                })
            };
            Ok(RawHttpResponse {
                status: 200,
                body: serde_json::to_vec(&body).unwrap(),
            })
        }
    }

    struct MockKettu {
        methods: Mutex<Vec<String>>,
        pages: Mutex<Vec<Value>>,
    }

    impl KettuTransport for MockKettu {
        fn send(
            &self,
            spec: KettuRequestSpec<'_>,
            _cancelled: &AtomicBool,
        ) -> Result<KettuHttpResponse, SharingError> {
            self.methods.lock().unwrap().push(spec.method.to_owned());
            let body = if spec.method == "DELETE" {
                self.pages.lock().unwrap().clear();
                Vec::new()
            } else {
                serde_json::to_vec(&json!({
                    "pages": *self.pages.lock().unwrap(),
                    "usage": { "bytes": 0, "limit": 100 }
                }))
                .unwrap()
            };
            Ok(KettuHttpResponse { status: 200, body })
        }
    }

    struct TestDeps {
        clock: AtomicU64,
        cipher: MockCipher,
        clipboard: MockClipboard,
        kettu_account_id: Mutex<Option<String>>,
        cf_calls: std::sync::Arc<Mutex<Vec<(String, String)>>>,
        kettu_methods: Mutex<Vec<String>>,
        kettu_pages: Mutex<Vec<Value>>,
        artifacts: Mutex<Vec<ArtifactBrief>>,
        fail_content_read: AtomicBool,
    }

    impl TestDeps {
        fn new() -> Self {
            Self {
                clock: AtomicU64::new(1_000_000),
                cipher: MockCipher {
                    enabled: AtomicBool::new(true),
                },
                clipboard: MockClipboard {
                    copied: Mutex::new(Vec::new()),
                },
                kettu_account_id: Mutex::new(None),
                cf_calls: std::sync::Arc::new(Mutex::new(Vec::new())),
                kettu_methods: Mutex::new(Vec::new()),
                kettu_pages: Mutex::new(Vec::new()),
                artifacts: Mutex::new(Vec::new()),
                fail_content_read: AtomicBool::new(false),
            }
        }
    }

    struct RecordingCf {
        out: std::sync::Arc<Mutex<Vec<(String, String)>>>,
    }

    impl CloudflareTransport for RecordingCf {
        fn request(
            &self,
            method: &str,
            url: &str,
            token: &str,
            cancelled: &AtomicBool,
        ) -> Result<RawHttpResponse, SharingError> {
            let inner = MockCloudflare {
                calls: Mutex::new(Vec::new()),
            };
            let res = inner.request(method, url, token, cancelled);
            self.out
                .lock()
                .unwrap()
                .extend(inner.calls.into_inner().unwrap());
            res
        }
    }

    impl RuntimeDeps for TestDeps {
        fn now_ms(&self) -> u64 {
            self.clock.load(Ordering::Acquire)
        }
        fn kettu_base(&self) -> String {
            "https://example.invalid".to_owned()
        }
        fn kettu_account(
            &self,
            _profile: &Path,
            cloud_enabled: bool,
        ) -> Result<Option<KettuAccountInfo>, &'static str> {
            if !cloud_enabled {
                return Ok(None);
            }
            Ok(self
                .kettu_account_id
                .lock()
                .unwrap()
                .clone()
                .map(|id| KettuAccountInfo {
                    id,
                    email: "private@example.invalid".to_owned(),
                }))
        }
        fn cipher(&self) -> &dyn CredentialCipher {
            &self.cipher
        }
        fn clipboard(&self) -> &dyn ClipboardCopy {
            &self.clipboard
        }
        fn cloudflare_transport(
            &self,
            _raw_settings: &Value,
        ) -> Result<Box<dyn CloudflareTransport>, SharingError> {
            Ok(Box::new(RecordingCf {
                out: std::sync::Arc::clone(&self.cf_calls),
            }))
        }
        fn with_kettu(
            &self,
            _profile: &Path,
            _raw_settings: &Value,
            _account_id: &str,
            cloud_enabled: bool,
            call: &mut dyn FnMut(&dyn KettuTransport, &str, &str) -> Result<Value, SharingError>,
        ) -> Result<Value, SharingError> {
            if !cloud_enabled {
                return Err(SharingError::new(SharingFailure::SignedOut));
            }
            let transport = MockKettu {
                methods: Mutex::new(Vec::new()),
                pages: Mutex::new(self.kettu_pages.lock().unwrap().clone()),
            };
            let res = call(&transport, "https://example.invalid", TEST_TOKEN);
            self.kettu_methods
                .lock()
                .unwrap()
                .extend(transport.methods.into_inner().unwrap());
            *self.kettu_pages.lock().unwrap() = transport.pages.into_inner().unwrap();
            res
        }
        fn list_artifacts(&self, _profile: &Path) -> Option<Vec<ArtifactBrief>> {
            let list = self.artifacts.lock().unwrap().clone();
            if let Some(first) = list.first() {
                let target = first.created_at + 20_000;
                let cur = self.clock.load(Ordering::Acquire);
                if target > cur {
                    self.clock.store(target, Ordering::Release);
                }
            }
            Some(list)
        }
        fn read_artifact_bundle(
            &self,
            _profile: &Path,
            _raw_settings: &Value,
            _id: &str,
            _version: u64,
            _active_account_id: Option<&str>,
        ) -> Result<LocalArtifactBundle, SharingFailure> {
            if self.fail_content_read.load(Ordering::Acquire) {
                panic!("No artifact should have been read while unconfirmed");
            }
            Ok(LocalArtifactBundle::NotFound)
        }
        fn claim_owner(&self, _profile: &Path, _id: &str, _account_id: &str) {}
    }

    fn assert_no_secrets(val: &Value) {
        let s = serde_json::to_string(val).unwrap();
        for secret in [
            ART_ID,
            "q7r9",
            "private@example.invalid",
            TEST_TOKEN,
            KEY_A,
            KEY_B,
        ] {
            assert!(!s.contains(secret), "leaked secret {secret} in {s}");
        }
    }

    #[test]
    fn cloudflare_connect_choices_expiry_remove_and_hardlink_guards() {
        let dir = tempfile::tempdir().unwrap();
        let deps = TestDeps::new();
        let raw_cloud_off = json!({ "cloud": { "enabled": false } });
        let cancel = AtomicBool::new(false);
        let mut engine = Engine::default();

        assert_eq!(
            engine.resume_with(dir.path(), &raw_cloud_off, &deps),
            ResumeOutcome::Untouched
        );

        let initial = engine
            .handle_request_with(
                dir.path(),
                &raw_cloud_off,
                &json!({ "action": "artifactSharing" }),
                &cancel,
                &deps,
            )
            .unwrap();
        assert_no_secrets(&initial.response);
        assert_eq!(initial.response["status"]["enabled"], json!(false));

        // Cloud off blocks setArtifactAuto.
        assert_eq!(
            engine
                .handle_request_with(
                    dir.path(),
                    &raw_cloud_off,
                    &json!({ "action": "setArtifactAuto", "value": true }),
                    &cancel,
                    &deps,
                )
                .unwrap_err(),
            "operation_restricted"
        );

        // Unexpected fields rejected.
        assert_eq!(
            engine
                .handle_request_with(
                    dir.path(),
                    &raw_cloud_off,
                    &json!({ "action": "connectCloudflare", "token": TEST_TOKEN, "accountId": KEY_A }),
                    &cancel,
                    &deps,
                )
                .unwrap_err(),
            "unexpected_field"
        );
        assert_eq!(
            engine
                .handle_request_with(
                    dir.path(),
                    &raw_cloud_off,
                    &json!({ "action": "unpublishArtifact", "url": "https://example.invalid", "confirmed": true }),
                    &cancel,
                    &deps,
                )
                .unwrap_err(),
            "unexpected_field"
        );

        // Invalid token format.
        let invalid = engine
            .handle_request_with(
                dir.path(),
                &raw_cloud_off,
                &json!({ "action": "connectCloudflare", "token": "invalid space" }),
                &cancel,
                &deps,
            )
            .unwrap();
        assert_eq!(invalid.response["failed"], json!("invalid_token"));

        // Encryption unavailable fails before network.
        deps.cipher.enabled.store(false, Ordering::Release);
        let enc_fail = engine
            .handle_request_with(
                dir.path(),
                &raw_cloud_off,
                &json!({ "action": "connectCloudflare", "token": TEST_TOKEN }),
                &cancel,
                &deps,
            )
            .unwrap();
        assert_eq!(enc_fail.response["failed"], json!("encryption"));
        assert!(deps.cf_calls.lock().unwrap().is_empty());
        deps.cipher.enabled.store(true, Ordering::Release);

        // Multi-account choice flow, fingerprint check, expiry check.
        let choices = engine
            .handle_request_with(
                dir.path(),
                &raw_cloud_off,
                &json!({ "action": "connectCloudflare", "token": TEST_TOKEN }),
                &cancel,
                &deps,
            )
            .unwrap();
        assert_no_secrets(&choices.response);
        assert_eq!(choices.response["choices"][0]["subdomain"], json!("alpha"));
        assert_eq!(choices.response["choices"][1]["subdomain"], json!("beta"));

        // Wrong token fingerprint -> conflict.
        assert_eq!(
            engine
                .handle_request_with(
                    dir.path(),
                    &raw_cloud_off,
                    &json!({ "action": "connectCloudflare", "token": "changed", "index": 1 }),
                    &cancel,
                    &deps,
                )
                .unwrap_err(),
            "conflict"
        );

        // Expired choice -> conflict.
        deps.clock.fetch_add(120_000, Ordering::AcqRel);
        assert_eq!(
            engine
                .handle_request_with(
                    dir.path(),
                    &raw_cloud_off,
                    &json!({ "action": "connectCloudflare", "token": TEST_TOKEN, "index": 1 }),
                    &cancel,
                    &deps,
                )
                .unwrap_err(),
            "conflict"
        );

        // Re-fetch choices and select index 1 -> beta.
        engine
            .handle_request_with(
                dir.path(),
                &raw_cloud_off,
                &json!({ "action": "connectCloudflare", "token": TEST_TOKEN }),
                &cancel,
                &deps,
            )
            .unwrap();
        let connected = engine
            .handle_request_with(
                dir.path(),
                &raw_cloud_off,
                &json!({ "action": "connectCloudflare", "token": TEST_TOKEN, "index": 1 }),
                &cancel,
                &deps,
            )
            .unwrap();
        assert_no_secrets(&connected.response);
        assert_eq!(
            connected.response["status"]["cloudflare"]["subdomain"],
            json!("beta")
        );

        // Stored file must NOT contain raw token.
        let file = store_file(dir.path());
        let on_disk = fs::read_to_string(&file).unwrap();
        assert!(!on_disk.contains(TEST_TOKEN));

        // removeCloudflare validation.
        assert_eq!(
            engine
                .handle_request_with(
                    dir.path(),
                    &raw_cloud_off,
                    &json!({ "action": "removeCloudflare", "confirmed": true, "subdomain": "different" }),
                    &cancel,
                    &deps,
                )
                .unwrap_err(),
            "conflict"
        );
        assert_eq!(
            engine
                .handle_request_with(
                    dir.path(),
                    &raw_cloud_off,
                    &json!({ "action": "removeCloudflare", "confirmed": false, "subdomain": "beta" }),
                    &cancel,
                    &deps,
                )
                .unwrap_err(),
            "conflict"
        );
        let removed = engine
            .handle_request_with(
                dir.path(),
                &raw_cloud_off,
                &json!({ "action": "removeCloudflare", "confirmed": true, "subdomain": "beta" }),
                &cancel,
                &deps,
            )
            .unwrap();
        assert!(removed.response["status"]["cloudflare"].is_null());
        assert!(removed.events.last().unwrap()["status"]["cloudflare"].is_null());

        // Hardlink protection -> operation_restricted.
        let hard = dir.path().join("published-artifacts.json.link");
        fs::hard_link(&file, &hard).unwrap();
        assert_eq!(
            engine
                .handle_request_with(
                    dir.path(),
                    &raw_cloud_off,
                    &json!({ "action": "artifactSharing" }),
                    &cancel,
                    &deps,
                )
                .unwrap_err(),
            "operation_restricted"
        );
        let _ = fs::remove_file(&hard);

        // Closed engine -> operation_restricted.
        engine.close();
        assert_eq!(
            engine
                .handle_request_with(
                    dir.path(),
                    &raw_cloud_off,
                    &json!({ "action": "artifactSharing" }),
                    &cancel,
                    &deps,
                )
                .unwrap_err(),
            "operation_restricted"
        );
    }

    #[test]
    fn consent_notice_is_account_bound_expiring_and_single_use() {
        let dir = tempfile::tempdir().unwrap();
        let deps = TestDeps::new();
        *deps.kettu_account_id.lock().unwrap() = Some(KEY_A.to_owned());
        deps.fail_content_read.store(true, Ordering::Release);
        let raw_cloud_on = json!({ "cloud": { "enabled": true } });
        let cancel = AtomicBool::new(false);
        let mut engine = Engine::default();

        // Confirmed without an active notice is rejected.
        assert_eq!(
            engine
                .handle_request_with(
                    dir.path(),
                    &raw_cloud_on,
                    &json!({ "action": "setArtifactAuto", "value": true, "confirmed": true }),
                    &cancel,
                    &deps,
                )
                .unwrap_err(),
            "operation_restricted"
        );

        let trigger_notice = |engine: &mut Engine, deps: &TestDeps| -> String {
            let created = deps.now_ms() + 1_000;
            *deps.artifacts.lock().unwrap() = vec![ArtifactBrief {
                id: ART_ID.to_owned(),
                version: 1,
                created_at: created,
                updated_at: created,
                deleted: false,
                owner_account_id: None,
            }];
            engine
                .handle_request_with(
                    dir.path(),
                    &raw_cloud_on,
                    &json!({ "action": "setArtifactAuto", "value": false }),
                    &cancel,
                    deps,
                )
                .unwrap();
            engine
                .handle_request_with(
                    dir.path(),
                    &raw_cloud_on,
                    &json!({ "action": "setArtifactAuto", "value": true }),
                    &cancel,
                    deps,
                )
                .unwrap();
            let evs = engine
                .run_auto_round_with(dir.path(), &raw_cloud_on, &cancel, deps)
                .unwrap();
            assert!(!evs.is_empty());
            let cur = engine
                .handle_request_with(
                    dir.path(),
                    &raw_cloud_on,
                    &json!({ "action": "artifactSharing" }),
                    &cancel,
                    deps,
                )
                .unwrap();
            assert_no_secrets(&cur.response);
            assert_eq!(cur.response["status"]["notice"], json!(true));
            cur.response["status"]["approval"]
                .as_str()
                .unwrap()
                .to_owned()
        };

        let stale = trigger_notice(&mut engine, &deps);

        // Enabling without approval while notice active is refused.
        assert_eq!(
            engine
                .handle_request_with(
                    dir.path(),
                    &raw_cloud_on,
                    &json!({ "action": "setArtifactAuto", "value": true }),
                    &cancel,
                    &deps,
                )
                .unwrap_err(),
            "operation_restricted"
        );

        // Switch Kettu account -> stale approval rejected.
        *deps.kettu_account_id.lock().unwrap() = Some(KEY_B.to_owned());
        engine
            .account_changed_with(dir.path(), &raw_cloud_on, &deps)
            .unwrap();
        let current = trigger_notice(&mut engine, &deps);
        assert_ne!(current, stale);
        assert_eq!(
            engine
                .handle_request_with(
                    dir.path(),
                    &raw_cloud_on,
                    &json!({ "action": "setArtifactAuto", "value": true, "confirmed": true, "approval": stale }),
                    &cancel,
                    &deps,
                )
                .unwrap_err(),
            "operation_restricted"
        );

        // Expire consent (5 min) -> rejected, next artifactSharing issues new approval.
        deps.clock.fetch_add(300_000, Ordering::AcqRel);
        assert_eq!(
            engine
                .handle_request_with(
                    dir.path(),
                    &raw_cloud_on,
                    &json!({ "action": "setArtifactAuto", "value": true, "confirmed": true, "approval": current }),
                    &cancel,
                    &deps,
                )
                .unwrap_err(),
            "operation_restricted"
        );
        let renewed = engine
            .handle_request_with(
                dir.path(),
                &raw_cloud_on,
                &json!({ "action": "artifactSharing" }),
                &cancel,
                &deps,
            )
            .unwrap()
            .response["status"]["approval"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_ne!(renewed, current);

        // Decline notice -> auto disabled.
        let declined = engine
            .handle_request_with(
                dir.path(),
                &raw_cloud_on,
                &json!({ "action": "setArtifactAuto", "value": false, "confirmed": false, "approval": renewed }),
                &cancel,
                &deps,
            )
            .unwrap();
        assert_eq!(declined.response["status"]["enabled"], json!(false));

        // Accept notice -> confirmed, single-use (replay fails).
        let last = trigger_notice(&mut engine, &deps);
        deps.artifacts.lock().unwrap().clear();
        let accepted = engine
            .handle_request_with(
                dir.path(),
                &raw_cloud_on,
                &json!({ "action": "setArtifactAuto", "value": true, "confirmed": true, "approval": last }),
                &cancel,
                &deps,
            )
            .unwrap();
        assert_eq!(accepted.response["status"]["notice"], json!(false));
        assert_eq!(accepted.response["status"]["enabled"], json!(true));
        assert_eq!(
            engine
                .handle_request_with(
                    dir.path(),
                    &raw_cloud_on,
                    &json!({ "action": "setArtifactAuto", "value": true, "confirmed": true, "approval": last }),
                    &cancel,
                    &deps,
                )
                .unwrap_err(),
            "operation_restricted"
        );
        assert!(
            deps.kettu_methods
                .lock()
                .unwrap()
                .iter()
                .all(|m| m == "GET")
        );
    }

    #[test]
    fn copy_published_and_unpublish_kettu_and_cloudflare() {
        let dir = tempfile::tempdir().unwrap();
        let deps = TestDeps::new();
        *deps.kettu_account_id.lock().unwrap() = Some(KEY_A.to_owned());
        let raw_cloud_on = json!({ "cloud": { "enabled": true } });
        let cancel = AtomicBool::new(false);

        // Seed v3 store with one code-protected Kettu page.
        let seed = json!({
            "version": 3,
            "account": null,
            "published": [{
                "id": ART_ID,
                "target": "kettu",
                "ref": "abcdefghij",
                "url": "https://kettu.page/p/abcdefghij",
                "version": 2,
                "publishedAt": 1234,
                "accountId": KEY_A,
                "accountEmail": "private@example.invalid",
                "access": "code",
                "code": "q7r9"
            }],
            "auto": null
        });
        fs::write(store_file(dir.path()), serde_json::to_vec(&seed).unwrap()).unwrap();
        *deps.kettu_pages.lock().unwrap() = vec![json!({
            "id": "abcdefghij",
            "url": "https://kettu.page/p/abcdefghij",
            "bytes": 42,
            "access": "code",
            "code": "q7r9"
        })];

        let mut engine = Engine::default();
        let status = engine
            .handle_request_with(
                dir.path(),
                &raw_cloud_on,
                &json!({ "action": "artifactSharing" }),
                &cancel,
                &deps,
            )
            .unwrap();
        assert_no_secrets(&status.response);
        let key = status.response["status"]["published"][0]["key"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(
            status.response["status"]["published"][0]["artifactDigest"],
            json!(artifact_digest(ART_ID))
        );

        // Copy link appends access code to clipboard without exposing code in wire reply.
        let copied = engine
            .handle_request_with(
                dir.path(),
                &raw_cloud_on,
                &json!({ "action": "copyPublished", "key": key }),
                &cancel,
                &deps,
            )
            .unwrap();
        assert_no_secrets(&copied.response);
        assert_eq!(copied.response["copied"], json!(true));
        assert_eq!(
            deps.clipboard.copied.lock().unwrap().as_slice(),
            &["https://kettu.page/p/abcdefghij Access code: q7r9".to_owned()]
        );

        // Unconfirmed unpublish is rejected.
        assert_eq!(
            engine
                .handle_request_with(
                    dir.path(),
                    &raw_cloud_on,
                    &json!({ "action": "unpublishArtifact", "key": key, "confirmed": false }),
                    &cancel,
                    &deps,
                )
                .unwrap_err(),
            "operation_restricted"
        );

        // Confirmed unpublish removes page and declines artifact.
        let unpublished = engine
            .handle_request_with(
                dir.path(),
                &raw_cloud_on,
                &json!({ "action": "unpublishArtifact", "key": key, "confirmed": true }),
                &cancel,
                &deps,
            )
            .unwrap();
        assert_no_secrets(&unpublished.response);
        assert_eq!(
            unpublished.response["status"]["published"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        assert!(
            deps.kettu_methods
                .lock()
                .unwrap()
                .iter()
                .any(|m| m == "DELETE")
        );
    }

    #[test]
    fn store_v1_migration_wire_address_and_with_meta() {
        // v1 store migration.
        let v1 = json!({
            "version": 1,
            "account": null,
            "published": [{
                "id": ART_ID,
                "worker": "ob-abcdefghijklmnop",
                "url": "https://ob-abcdefghijklmnop.studio.workers.dev/",
                "version": 1,
                "publishedAt": 50,
                "accountId": KEY_A
            }]
        });
        let parsed = store::parse_sharing_file(&v1).unwrap();
        assert_eq!(parsed.version, 3);
        assert_eq!(parsed.published.len(), 1);
        assert_eq!(parsed.published[0].target, SharingTarget::Cloudflare);
        assert_eq!(parsed.published[0].ref_id, "ob-abcdefghijklmnop");
        assert_eq!(parsed.published[0].access, ShareAccess::Public);

        // Wire address rejects query, credentials, javascript.
        assert_eq!(
            wire_address("https://example.invalid/p?auth=secret"),
            Err(OPERATION_RESTRICTED)
        );
        assert_eq!(
            wire_address("https://user:pass@example.invalid"),
            Err(OPERATION_RESTRICTED)
        );
        assert_eq!(
            wire_address("javascript:void(0)"),
            Err(OPERATION_RESTRICTED)
        );
        assert_eq!(
            wire_address("https://example.invalid/p").unwrap(),
            "https://example.invalid/p"
        );

        // HTML with_meta inserts right after <head> and skips comment heads.
        let html = "<!doctype html><!-- <head>fake</head> --><html><head><title>Hi</title></head><body></body></html>";
        let injected = auto::with_meta(html);
        let head_end = html.find("<title>").unwrap();
        assert!(injected[head_end..].starts_with("<meta http-equiv=\"Content-Security-Policy\""));
        assert!(injected.contains("<meta name=\"robots\" content=\"noindex\"><title>Hi</title>"));
    }

    #[test]
    fn unanswered_matching_and_plan_auto() {
        let sent = UnansweredPublish {
            id: ART_ID.to_owned(),
            publish_id: "11111111-1111-4111-8111-111111111111".to_owned(),
            account_id: KEY_A.to_owned(),
            account_email: None,
            version: 1,
            sent_at: 100_000,
            access: ShareAccess::Private,
            bytes: 256,
            before: Some(vec![]),
            unmatched: None,
            diagrams_digest: None,
        };
        let page = KettuPage {
            id: "abcdefghij".to_owned(),
            url: "https://kettu.page/p/abcdefghij".to_owned(),
            bytes: 256,
            created_at: Some(100_500),
            publish_id: Some(Some(sent.publish_id.clone())),
            access: ShareAccess::Private,
            code: None,
            code_locked: false,
        };
        assert_eq!(
            find_published(&sent, std::slice::from_ref(&page), &HashSet::new(), &[]),
            UnansweredFinding::Found(page)
        );

        let auto = AutoState {
            enabled: true,
            confirmed: true,
            chosen: true,
            since: Some(50_000),
            account_id: Some(KEY_A.to_owned()),
            declined: Vec::new(),
        };
        let brief = ArtifactBrief {
            id: ART_ID.to_owned(),
            version: 1,
            created_at: 60_000,
            updated_at: 60_000,
            deleted: false,
            owner_account_id: None,
        };
        let early = auto::plan_auto(std::slice::from_ref(&brief), &[], &auto, KEY_A, 62_000);
        assert!(early.steps.is_empty());
        assert_eq!(early.wait, Some(3_000));
        let ready = auto::plan_auto(&[brief], &[], &auto, KEY_A, 66_000);
        assert_eq!(
            ready.steps,
            vec![AutoStep::Publish {
                id: ART_ID.to_owned(),
                version: 1,
            }]
        );
        assert_eq!(ready.wait, None);
    }

    // -----------------------------------------------------------------------
    // Regression tests: typed artifacts, canvas baking, diagram baking,
    // staleness auto-update, path/asset security, and OAuth hookup
    // -----------------------------------------------------------------------

    const DOC_ART_ID: &str = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D1";
    const SLIDES_ART_ID: &str = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D2";
    const DIAG_ART_ID: &str = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3";
    const FOREIGN_DIAG_ID: &str = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D4";
    const OTHER_ACCT_DIAG_ID: &str = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D5";
    const CANVAS_ART_ID: &str = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D6";
    const SECRET_SECOND_PAGE: &str = "SECRET_SECOND_PAGE_SHOULD_NEVER_PUBLISH";
    const PNG_BYTES: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";

    struct FakePngRasterizer {
        bytes: Option<Vec<u8>>,
        calls: Mutex<Vec<(String, u32, u32)>>,
    }

    impl FakePngRasterizer {
        fn valid() -> Self {
            Self {
                bytes: Some(PNG_BYTES.to_vec()),
                calls: Mutex::new(Vec::new()),
            }
        }
        fn returning(bytes: Option<Vec<u8>>) -> Self {
            Self {
                bytes,
                calls: Mutex::new(Vec::new()),
            }
        }
    }

    impl DiagramRasterizer for FakePngRasterizer {
        fn rasterize(&self, svg: &str, width: u32, height: u32) -> Option<Vec<u8>> {
            self.calls
                .lock()
                .unwrap()
                .push((svg.to_owned(), width, height));
            self.bytes.clone()
        }
    }

    fn init_test_artifact_db(profile: &Path) -> rusqlite::Connection {
        let state_dir = profile.join("state");
        let content_dir = profile.join("artifacts").join("content");
        fs::create_dir_all(&state_dir).unwrap();
        fs::create_dir_all(&content_dir).unwrap();
        let db_path = state_dir.join("threads.db");
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "PRAGMA user_version = 20;
             CREATE TABLE artifacts (
               id TEXT PRIMARY KEY,
               project TEXT NOT NULL,
               title TEXT NOT NULL,
               head INTEGER NOT NULL,
               created_at INTEGER NOT NULL,
               updated_at INTEGER NOT NULL,
               deleted_at INTEGER,
               owner_account_id TEXT
             );
             CREATE TABLE artifact_versions (
               artifact_id TEXT NOT NULL,
               n INTEGER NOT NULL,
               PRIMARY KEY (artifact_id, n)
             );
             CREATE TABLE artifact_types (
               artifact_id TEXT NOT NULL,
               n INTEGER NOT NULL,
               type TEXT NOT NULL,
               format INTEGER NOT NULL,
               PRIMARY KEY (artifact_id, n)
             );
             CREATE TABLE artifact_files (
               artifact_id TEXT NOT NULL,
               n INTEGER NOT NULL,
               path TEXT NOT NULL,
               hash TEXT NOT NULL,
               PRIMARY KEY (artifact_id, n, path)
             );",
        )
        .unwrap();
        conn
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_test_artifact(
        profile: &Path,
        conn: &rusqlite::Connection,
        id: &str,
        project: &str,
        title: &str,
        version: i64,
        owner: Option<&str>,
        type_info: Option<(&str, i64)>,
        files: &[(&str, &[u8])],
    ) {
        conn.execute(
            "INSERT OR REPLACE INTO artifacts (id, project, title, head, created_at, updated_at, deleted_at, owner_account_id)
             VALUES (?1, ?2, ?3, ?4, 1000, 1000, NULL, ?5)",
            rusqlite::params![id, project, title, version, owner],
        )
        .unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO artifact_versions (artifact_id, n) VALUES (?1, ?2)",
            rusqlite::params![id, version],
        )
        .unwrap();
        if let Some((tname, tfmt)) = type_info {
            conn.execute(
                "INSERT OR REPLACE INTO artifact_types (artifact_id, n, type, format) VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![id, version, tname, tfmt],
            )
            .unwrap();
        }
        let content_dir = profile.join("artifacts").join("content");
        for (path, bytes) in files {
            let hash = sha256_hex(bytes);
            fs::write(content_dir.join(&hash), bytes).unwrap();
            conn.execute(
                "INSERT OR REPLACE INTO artifact_files (artifact_id, n, path, hash) VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![id, version, path, hash],
            )
            .unwrap();
        }
    }

    fn static_viewer_provider() -> viewers::StaticViewerAssets {
        viewers::StaticViewerAssets::new()
            .with_type_assets(
                viewers::ArtifactTypeName::Document,
                vec![
                    viewers::ViewerAsset {
                        path: "document.js".into(),
                        bytes: b"console.log('doc-viewer')".to_vec(),
                    },
                    viewers::ViewerAsset {
                        path: "document.css".into(),
                        bytes: b"body{}".to_vec(),
                    },
                ],
            )
            .with_language_grammar(
                "rust",
                vec![viewers::ViewerAsset {
                    path: "chunks/lang-rust.js".into(),
                    bytes: b"export default 'rust'".to_vec(),
                }],
            )
            .with_type_assets(
                viewers::ArtifactTypeName::Slides,
                vec![
                    viewers::ViewerAsset {
                        path: "slides.js".into(),
                        bytes: b"console.log('slides-viewer')".to_vec(),
                    },
                    viewers::ViewerAsset {
                        path: "slides.css".into(),
                        bytes: b"body{}".to_vec(),
                    },
                ],
            )
            .with_type_assets(
                viewers::ArtifactTypeName::Sheet,
                vec![
                    viewers::ViewerAsset {
                        path: "sheet.js".into(),
                        bytes: b"console.log('sheet-viewer')".to_vec(),
                    },
                    viewers::ViewerAsset {
                        path: "sheet.css".into(),
                        bytes: b"body{}".to_vec(),
                    },
                ],
            )
            .with_type_assets(
                viewers::ArtifactTypeName::Diagram,
                vec![
                    viewers::ViewerAsset {
                        path: "diagram.js".into(),
                        bytes: b"console.log('diagram-viewer')".to_vec(),
                    },
                    viewers::ViewerAsset {
                        path: "diagram.css".into(),
                        bytes: b"body{}".to_vec(),
                    },
                ],
            )
    }

    #[test]
    fn typed_artifact_requires_viewer_and_loads_code_grammars() {
        let dir = tempfile::tempdir().unwrap();
        let conn = init_test_artifact_db(dir.path());
        let md = b"# Spec\n\n```Rust\nfn main() {}\n```\n\n~~~ts\nconst x = 1\n~~~\n";
        insert_test_artifact(
            dir.path(),
            &conn,
            DOC_ART_ID,
            "/proj",
            "Spec",
            1,
            Some(KEY_A),
            Some(("document", 1)),
            &[("document.md", md)],
        );
        drop(conn);

        assert_eq!(
            viewers::fence_languages(std::str::from_utf8(md).unwrap()),
            vec!["rust".to_owned(), "ts".to_owned()]
        );

        // Missing viewer provider MUST refuse to publish (never viewerless or placeholder).
        let no_viewer = ArtifactBundleContext {
            active_account_id: Some(KEY_A),
            locale: PublishLocale::En,
            viewer_assets: None,
            rasterize_diagram: None,
        };
        assert_eq!(
            read_local_artifact_bundle(dir.path(), DOC_ART_ID, 1, &no_viewer).unwrap_err(),
            SharingFailure::Failed
        );

        // With viewer provider: emits index.html (with CSP/noindex + kettu-viewer config),
        // _kettu/viewer/document.js, document.css, chunks/lang-rust.js, and document.md.
        let provider = static_viewer_provider();
        let with_viewer = ArtifactBundleContext {
            active_account_id: Some(KEY_A),
            locale: PublishLocale::ZhCn,
            viewer_assets: Some(&provider),
            rasterize_diagram: None,
        };
        let bundle = read_local_artifact_bundle(dir.path(), DOC_ART_ID, 1, &with_viewer).unwrap();
        let LocalArtifactBundle::Ready {
            files,
            version,
            diagrams_digest,
            ..
        } = bundle
        else {
            panic!("expected ready typed bundle");
        };
        assert_eq!(version, 1);
        assert_eq!(diagrams_digest, None);
        let paths: HashSet<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert!(paths.contains("index.html"));
        assert!(paths.contains("_kettu/viewer/document.js"));
        assert!(paths.contains("_kettu/viewer/document.css"));
        assert!(paths.contains("_kettu/viewer/chunks/lang-rust.js"));
        assert!(paths.contains("document.md"));
        let index =
            std::str::from_utf8(&files.iter().find(|f| f.path == "index.html").unwrap().bytes)
                .unwrap();
        assert!(index.contains("Content-Security-Policy"));
        assert!(index.contains("noindex"));
        assert!(index.contains("id=\"kettu-viewer\""));
        assert!(index.contains("\"locale\":\"zh-CN\""));
        assert!(index.contains("_kettu/viewer/document.js"));

        // DiskViewerAssets reads packaged viewers/ directory + parts.json safely.
        let viewer_dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(viewer_dir.path().join("chunks")).unwrap();
        fs::write(viewer_dir.path().join("document.js"), b"js").unwrap();
        fs::write(viewer_dir.path().join("document.css"), b"css").unwrap();
        fs::write(viewer_dir.path().join("chunks/lang-rust.js"), b"rs").unwrap();
        fs::write(
            viewer_dir.path().join("parts.json"),
            r#"{"document":["document.js","document.css"],"grammars":{"rust":["chunks/lang-rust.js"]}}"#,
        )
        .unwrap();
        let disk = viewers::DiskViewerAssets::new(viewer_dir.path().to_path_buf());
        let loaded = disk
            .viewer_files(viewers::ArtifactTypeName::Document, &["rust".to_owned()])
            .unwrap();
        assert_eq!(loaded.len(), 3);
    }

    #[test]
    fn canvas_baking_remaps_index_page_and_preserves_custom_entry() {
        let dir = tempfile::tempdir().unwrap();
        let conn = init_test_artifact_db(dir.path());
        let canvas_json = serde_json::to_vec(&json!({
            "format": 1,
            "canvases": [{ "id": "c1", "name": "Flow" }],
            "pages": [
                { "id": "p1", "canvas": "c1", "name": "Overview", "file": "index.html" },
                { "id": "p2", "canvas": "c1", "name": "Detail", "file": "detail.html" }
            ],
            "notes": [
                {
                    "id": "n1",
                    "canvas": "c1",
                    "kind": "arrow",
                    "color": "blue",
                    "x1": 0,
                    "y1": 0,
                    "x2": 100,
                    "y2": 100,
                    "from": "p1",
                    "to": "p2"
                },
                {
                    "id": "n2",
                    "canvas": "c1",
                    "kind": "pen",
                    "color": "ink",
                    "points": [10, 10, 0.5, 40, 25, 0.8],
                    "width": 4,
                    "marker": false
                }
            ]
        }))
        .unwrap();
        insert_test_artifact(
            dir.path(),
            &conn,
            CANVAS_ART_ID,
            "/proj",
            "Design </script> Deck",
            1,
            Some(KEY_A),
            None,
            &[
                ("canvas.json", &canvas_json),
                (
                    "index.html",
                    b"<!doctype html><html><head></head><body>Frame 0</body></html>",
                ),
                (
                    "detail.html",
                    b"<!doctype html><html><head></head><body>Frame 1</body></html>",
                ),
                ("style.css", b"body{margin:0}"),
            ],
        );
        drop(conn);

        let ctx = ArtifactBundleContext {
            active_account_id: Some(KEY_A),
            locale: PublishLocale::ZhCn,
            viewer_assets: None,
            rasterize_diagram: None,
        };
        let bundle = read_local_artifact_bundle(dir.path(), CANVAS_ART_ID, 1, &ctx).unwrap();
        let LocalArtifactBundle::Ready { files, .. } = bundle else {
            panic!("expected ready canvas bundle");
        };
        let by_path: HashMap<&str, &[u8]> = files
            .iter()
            .map(|f| (f.path.as_str(), f.bytes.as_slice()))
            .collect();
        assert!(by_path.contains_key("index.html"));
        assert!(by_path.contains_key("canvas-index.html"));
        assert!(by_path.contains_key("detail.html"));
        assert!(by_path.contains_key("canvas.json"));

        let overview = std::str::from_utf8(by_path["index.html"]).unwrap();
        assert!(canvas::is_canvas_overview(overview));
        assert!(overview.contains("Content-Security-Policy"));
        assert!(overview.contains("lang=\"zh-CN\""));
        assert!(overview.contains("\"file\":\"canvas-index.html\""));
        assert!(!overview.contains("\"file\":\"index.html\""));
        assert!(!overview.contains("<title>Design </script>"));

        let frame0 = std::str::from_utf8(by_path["canvas-index.html"]).unwrap();
        assert!(frame0.contains("Frame 0"));
        assert!(frame0.contains("Content-Security-Policy"));

        let updated_canvas = std::str::from_utf8(by_path["canvas.json"]).unwrap();
        let reparsed = canvas::parse_canvas_doc(updated_canvas).unwrap();
        assert_eq!(reparsed.pages[0].file, "canvas-index.html");

        // Standalone custom index.html not referenced by canvas.json is preserved untouched.
        let custom_doc =
            canvas::parse_canvas_doc(r#"{"pages":[{"id":"p1","name":"Home","file":"home.html"}]}"#)
                .unwrap();
        let custom_plan = canvas::plan_canvas_export(
            &custom_doc,
            &[
                "canvas.json".into(),
                "index.html".into(),
                "home.html".into(),
            ],
            "Custom",
            &canvas::CanvasOverviewWords::for_locale(PublishLocale::En),
        )
        .unwrap();
        assert!(custom_plan.is_none());

        // Case-insensitive collision avoidance for remapped index path.
        assert_eq!(
            canvas::remap_canvas_index_path(&[
                "canvas.json".into(),
                "index.html".into(),
                "Canvas-Index.HTML".into(),
                "canvas-index-2.html".into(),
            ]),
            "canvas-index-3.html"
        );
    }

    #[test]
    fn embedded_diagrams_bake_cleanly_enforce_isolation_and_refuse_missing_rasterizer() {
        let dir = tempfile::tempdir().unwrap();
        let conn = init_test_artifact_db(dir.path());

        // Same-project diagram with 2 pages (only "public" is referenced; "secret" must never leak).
        let diagram_json = serde_json::to_vec(&json!({
            "title": "Architecture",
            "pages": [
                {
                    "id": "public",
                    "name": "Public flow",
                    "direction": "right",
                    "nodes": [
                        { "id": "a", "shape": "start-end", "text": "Client", "color": "blue" },
                        { "id": "b", "shape": "step", "text": "API" }
                    ],
                    "edges": [{ "from": "a", "to": "b", "text": "HTTPS" }]
                },
                {
                    "id": "secret",
                    "name": SECRET_SECOND_PAGE,
                    "direction": "right",
                    "nodes": [{ "id": "s", "shape": "step", "text": SECRET_SECOND_PAGE }],
                    "edges": []
                }
            ]
        }))
        .unwrap();
        insert_test_artifact(
            dir.path(),
            &conn,
            DIAG_ART_ID,
            "/proj-a",
            "Architecture",
            1,
            Some(KEY_A),
            Some(("diagram", 1)),
            &[("diagram.json", &diagram_json)],
        );

        // Other-project diagram and other-account diagram must NEVER leak title or SVG.
        insert_test_artifact(
            dir.path(),
            &conn,
            FOREIGN_DIAG_ID,
            "/proj-other",
            "SECRET_FOREIGN_PROJECT_TITLE",
            1,
            Some(KEY_A),
            Some(("diagram", 1)),
            &[("diagram.json", &diagram_json)],
        );
        insert_test_artifact(
            dir.path(),
            &conn,
            OTHER_ACCT_DIAG_ID,
            "/proj-a",
            "SECRET_OTHER_ACCOUNT_TITLE",
            1,
            Some(KEY_B),
            Some(("diagram", 1)),
            &[("diagram.json", &diagram_json)],
        );

        // Document with reference-style diagram, mixed-case Kettu://, other-project,
        // other-account, and a fenced code block containing a literal kettu:// example.
        let doc_md = format!(
            "# Release\n\n\
             ![Public flow][flow]\n\n\
             ![Foreign](kettu://artifact/{FOREIGN_DIAG_ID})\n\n\
             ![OtherAcct](kettu://artifact/{OTHER_ACCT_DIAG_ID})\n\n\
             ![Mixed](Kettu://artifact/{FOREIGN_DIAG_ID})\n\n\
             ```md\n![Example](kettu://artifact/{DIAG_ART_ID})\n```\n\n\
             [flow]: kettu://artifact/{DIAG_ART_ID}/page/public\n"
        );
        insert_test_artifact(
            dir.path(),
            &conn,
            DOC_ART_ID,
            "/proj-a",
            "Release",
            1,
            Some(KEY_A),
            Some(("document", 1)),
            &[("document.md", doc_md.as_bytes())],
        );

        // Slides deck with diagram layout, bullets.diagram, and free diagram element.
        let slides_json = serde_json::to_vec(&json!({
            "theme": "dark",
            "slides": [
                {
                    "layout": "diagram",
                    "title": "System",
                    "diagram": DIAG_ART_ID,
                    "page": "public",
                    "boxes": { "diagram": { "x": 80, "y": 120, "w": 900, "h": 480 } }
                },
                {
                    "layout": "bullets",
                    "title": "Unavailable",
                    "bullets": ["Point"],
                    "diagram": FOREIGN_DIAG_ID,
                    "alt": "Drop me",
                    "boxes": { "diagram": { "x": 640, "y": 120, "w": 560, "h": 480 } }
                },
                {
                    "layout": "blank",
                    "elements": [
                        { "type": "diagram", "x": 50, "y": 50, "w": 400, "h": 240, "diagram": DIAG_ART_ID, "page": "public" },
                        { "type": "diagram", "x": 500, "y": 50, "w": 400, "h": 240, "diagram": OTHER_ACCT_DIAG_ID, "alt": "Hidden" }
                    ]
                }
            ]
        }))
        .unwrap();
        insert_test_artifact(
            dir.path(),
            &conn,
            SLIDES_ART_ID,
            "/proj-a",
            "Deck",
            1,
            Some(KEY_A),
            Some(("slides", 1)),
            &[("slides.json", &slides_json)],
        );
        drop(conn);

        let provider = static_viewer_provider();

        // 1. Missing rasterizer MUST fail closed with Unavailable (no raw kettu:// publish).
        let no_raster = ArtifactBundleContext {
            active_account_id: Some(KEY_A),
            locale: PublishLocale::En,
            viewer_assets: Some(&provider),
            rasterize_diagram: None,
        };
        assert_eq!(
            read_local_artifact_bundle(dir.path(), DOC_ART_ID, 1, &no_raster).unwrap_err(),
            SharingFailure::Unavailable
        );
        assert_eq!(
            read_local_artifact_bundle(dir.path(), SLIDES_ART_ID, 1, &no_raster).unwrap_err(),
            SharingFailure::Unavailable
        );

        // 2. Non-PNG / None rasterizer output MUST fail closed with Failed (no placeholder bytes).
        let bad_raster = FakePngRasterizer::returning(Some(b"not-a-png".to_vec()));
        let bad_ctx = ArtifactBundleContext {
            active_account_id: Some(KEY_A),
            locale: PublishLocale::En,
            viewer_assets: Some(&provider),
            rasterize_diagram: Some(&bad_raster),
        };
        assert_eq!(
            read_local_artifact_bundle(dir.path(), DOC_ART_ID, 1, &bad_ctx).unwrap_err(),
            SharingFailure::Failed
        );

        // 3. Valid rasterizer bakes document cleanly with zero leaks.
        let raster = FakePngRasterizer::valid();
        let ok_ctx = ArtifactBundleContext {
            active_account_id: Some(KEY_A),
            locale: PublishLocale::En,
            viewer_assets: Some(&provider),
            rasterize_diagram: Some(&raster),
        };
        let doc_bundle = read_local_artifact_bundle(dir.path(), DOC_ART_ID, 1, &ok_ctx).unwrap();
        let LocalArtifactBundle::Ready {
            files: doc_files,
            diagrams_digest: doc_digest,
            ..
        } = doc_bundle
        else {
            panic!("expected ready baked document");
        };
        assert!(doc_digest.is_some());
        let baked_md = std::str::from_utf8(
            &doc_files
                .iter()
                .find(|f| f.path == "document.md")
                .unwrap()
                .bytes,
        )
        .unwrap();
        assert!(baked_md.contains("![Public flow](images/kettu-diagram-1.png)"));
        assert!(baked_md.contains("*(Foreign)*"));
        assert!(baked_md.contains("*(OtherAcct)*"));
        assert!(baked_md.contains("*(Mixed)*"));
        // Reference definition used only by diagram image was stripped; code block kept.
        assert!(!baked_md.contains("[flow]:"));
        assert!(!baked_md.contains(FOREIGN_DIAG_ID));
        assert!(!baked_md.contains(OTHER_ACCT_DIAG_ID));
        assert!(!baked_md.contains("SECRET_FOREIGN_PROJECT_TITLE"));
        assert!(!baked_md.contains("SECRET_OTHER_ACCOUNT_TITLE"));
        assert!(!baked_md.contains(SECRET_SECOND_PAGE));
        assert!(
            doc_files
                .iter()
                .any(|f| f.path == "images/kettu-diagram-1.png")
        );
        // Exactly one ready diagram SVG rasterized, containing no secret page text.
        {
            let calls = raster.calls.lock().unwrap();
            assert_eq!(calls.len(), 1);
            assert!(calls[0].0.contains("Client"));
            assert!(!calls[0].0.contains(SECRET_SECOND_PAGE));
        }

        // 4. Valid rasterizer bakes dark-theme slide deck cleanly with zero ID leaks.
        let slides_raster = FakePngRasterizer::valid();
        let slides_ctx = ArtifactBundleContext {
            active_account_id: Some(KEY_A),
            locale: PublishLocale::En,
            viewer_assets: Some(&provider),
            rasterize_diagram: Some(&slides_raster),
        };
        let slides_bundle =
            read_local_artifact_bundle(dir.path(), SLIDES_ART_ID, 1, &slides_ctx).unwrap();
        let LocalArtifactBundle::Ready {
            files: slide_files,
            diagrams_digest: slide_digest,
            ..
        } = slides_bundle
        else {
            panic!("expected ready baked slides");
        };
        assert!(slide_digest.is_some());
        let baked_deck_str = std::str::from_utf8(
            &slide_files
                .iter()
                .find(|f| f.path == "slides.json")
                .unwrap()
                .bytes,
        )
        .unwrap();
        assert!(!baked_deck_str.contains(DIAG_ART_ID));
        assert!(!baked_deck_str.contains(FOREIGN_DIAG_ID));
        assert!(!baked_deck_str.contains(OTHER_ACCT_DIAG_ID));
        assert!(!baked_deck_str.contains(SECRET_SECOND_PAGE));
        let baked_deck: Value = serde_json::from_str(baked_deck_str).unwrap();
        assert_eq!(baked_deck["slides"][0]["layout"], json!("image"));
        assert_eq!(
            baked_deck["slides"][0]["image"],
            json!("images/kettu-diagram-1.png")
        );
        assert!(baked_deck["slides"][0]["boxes"]["image"].is_object());
        assert!(baked_deck["slides"][1].get("diagram").is_none());
        assert!(baked_deck["slides"][1].get("alt").is_none());
        assert!(baked_deck["slides"][1].get("boxes").is_none());
        assert_eq!(
            baked_deck["slides"][2]["elements"][0]["type"],
            json!("image")
        );
        assert_eq!(
            baked_deck["slides"][2]["elements"][1]["type"],
            json!("text")
        );
        // Dark theme deck rendered SVG with dark palette ground (#141416).
        assert!(slides_raster.calls.lock().unwrap()[0].0.contains("#141416"));
    }

    #[test]
    fn diagram_staleness_triggers_auto_update_and_ignores_legacy_pages() {
        let auto = AutoState {
            enabled: true,
            confirmed: true,
            chosen: true,
            since: Some(50_000),
            account_id: Some(KEY_A.to_owned()),
            declined: Vec::new(),
        };
        let tracked_page = PublishedPage {
            id: DOC_ART_ID.to_owned(),
            target: SharingTarget::Kettu,
            ref_id: "abcdefghij".to_owned(),
            url: "https://kettu.page/p/abcdefghij".to_owned(),
            version: 1,
            published_at: 60_000,
            account_id: KEY_A.to_owned(),
            account_email: None,
            owner_account_id: None,
            access: ShareAccess::Private,
            code: None,
            unconfirmed: None,
            diagrams_digest: Some("digest-v1".to_owned()),
        };
        let legacy_page = PublishedPage {
            id: ART_ID.to_owned(),
            diagrams_digest: None,
            ..tracked_page.clone()
        };
        let briefs = vec![
            ArtifactBrief {
                id: DOC_ART_ID.to_owned(),
                version: 1,
                created_at: 55_000,
                updated_at: 55_000,
                deleted: false,
                owner_account_id: Some(KEY_A.to_owned()),
            },
            ArtifactBrief {
                id: ART_ID.to_owned(),
                version: 1,
                created_at: 55_000,
                updated_at: 55_000,
                deleted: false,
                owner_account_id: Some(KEY_A.to_owned()),
            },
        ];
        let mut stale = HashMap::new();
        stale.insert(
            DOC_ART_ID.to_owned(),
            StaleDiagramEntry {
                digest: "digest-v2".to_owned(),
                changed_at: 70_000,
            },
        );
        stale.insert(
            ART_ID.to_owned(),
            StaleDiagramEntry {
                digest: "digest-v2".to_owned(),
                changed_at: 70_000,
            },
        );

        // Before quiet window: waits.
        let early = plan_auto_with_diagrams(
            &briefs,
            &[tracked_page.clone(), legacy_page.clone()],
            &auto,
            KEY_A,
            72_000,
            &stale,
        );
        assert!(early.steps.is_empty());
        assert_eq!(early.wait, Some(3_000));

        // After quiet window: ONLY the tracked page updates; legacy page without digest is ignored.
        let due = plan_auto_with_diagrams(
            &briefs,
            &[tracked_page.clone(), legacy_page],
            &auto,
            KEY_A,
            76_000,
            &stale,
        );
        assert_eq!(
            due.steps,
            vec![AutoStep::Update {
                id: DOC_ART_ID.to_owned(),
                version: 1,
                diagrams_digest: Some("digest-v2".to_owned()),
            }]
        );
        assert!(needs_diagram_update(&tracked_page, &due.steps[0]));
    }

    #[test]
    fn artifact_path_and_asset_validation_blocks_traversal_reserved_and_clashes() {
        assert!(auto::validate_publish_artifact_path("index.html"));
        assert!(auto::validate_publish_artifact_path("images/chart-1.png"));
        assert!(!auto::validate_publish_artifact_path(""));
        assert!(!auto::validate_publish_artifact_path("/etc/passwd"));
        assert!(!auto::validate_publish_artifact_path("../escape.html"));
        assert!(!auto::validate_publish_artifact_path("a\\b.html"));
        assert!(!auto::validate_publish_artifact_path(
            "_kettu/viewer/document.js"
        ));
        assert!(!auto::validate_publish_artifact_path("CON.html"));
        assert!(!auto::validate_publish_artifact_path("nul.txt"));
        assert!(!auto::validate_publish_artifact_path("trailing."));

        let dir = tempfile::tempdir().unwrap();
        let conn = init_test_artifact_db(dir.path());
        // Case-clashing paths rejected.
        insert_test_artifact(
            dir.path(),
            &conn,
            ART_ID,
            "/proj",
            "Bad",
            1,
            Some(KEY_A),
            None,
            &[("Index.html", b"<p>a</p>"), ("index.html", b"<p>b</p>")],
        );
        drop(conn);
        let ctx = ArtifactBundleContext {
            active_account_id: Some(KEY_A),
            locale: PublishLocale::En,
            viewer_assets: None,
            rasterize_diagram: None,
        };
        assert_eq!(
            read_local_artifact_bundle(dir.path(), ART_ID, 1, &ctx).unwrap_err(),
            SharingFailure::Failed
        );
    }

    #[test]
    fn proxy_resolution_honors_network_proxy_sealed_url_no_proxy_and_fails_closed() {
        use base64::Engine as _;
        use base64::engine::general_purpose::STANDARD;
        use kettu::{ProxyRoute, resolve_proxy_for_url};
        use reqwest::Url;

        let target = Url::parse("https://www.kettu.sh/api/v1/shares").unwrap();
        let cf_target = Url::parse("https://api.cloudflare.com/client/v4/accounts").unwrap();
        let cipher = MockCipher {
            enabled: AtomicBool::new(true),
        };
        let no_env = |_: &str| -> Option<String> { None };

        // 1. Plain networkProxy with noProxy bypass.
        let plain_cfg = json!({
            "networkProxy": {
                "url": "http://127.0.0.1:7890",
                "noProxy": "api.cloudflare.com, localhost"
            }
        });
        match resolve_proxy_for_url(&plain_cfg, &target, &cipher, &no_env).unwrap() {
            ProxyRoute::HttpProxy(secret) => {
                assert_eq!(secret.as_str().unwrap(), "http://127.0.0.1:7890/");
                assert!(!format!("{:?}", ProxyRoute::HttpProxy(secret)).contains("7890"));
            }
            ProxyRoute::Direct => panic!("expected http proxy for kettu"),
        }
        assert!(matches!(
            resolve_proxy_for_url(&plain_cfg, &cf_target, &cipher, &no_env).unwrap(),
            ProxyRoute::Direct
        ));

        // 2. Sealed networkProxy unseals via cipher and fails closed when cipher unavailable.
        let raw_proxy = "http://user:pass@127.0.0.1:8080";
        let sealed = STANDARD.encode(cipher.encrypt(raw_proxy.as_bytes()).unwrap());
        let sealed_cfg = json!({
            "networkProxy": {
                "sealedUrl": sealed,
                "noProxy": ""
            }
        });
        match resolve_proxy_for_url(&sealed_cfg, &target, &cipher, &no_env).unwrap() {
            ProxyRoute::HttpProxy(secret) => {
                assert_eq!(secret.as_str().unwrap(), "http://user:pass@127.0.0.1:8080/");
                let dbg = format!("{:?}", ProxyRoute::HttpProxy(secret));
                assert!(!dbg.contains("pass"));
                assert!(!dbg.contains("user"));
            }
            ProxyRoute::Direct => panic!("expected unsealed proxy"),
        }
        cipher.enabled.store(false, Ordering::Release);
        assert_eq!(
            resolve_proxy_for_url(&sealed_cfg, &target, &cipher, &no_env)
                .unwrap_err()
                .failure,
            SharingFailure::Unavailable
        );
        cipher.enabled.store(true, Ordering::Release);

        // 3. Unsupported proxy scheme fails closed (never falls back to direct).
        let socks_cfg = json!({
            "networkProxy": {
                "url": "socks5://127.0.0.1:1080",
                "noProxy": ""
            }
        });
        assert_eq!(
            resolve_proxy_for_url(&socks_cfg, &target, &cipher, &no_env)
                .unwrap_err()
                .failure,
            SharingFailure::Unavailable
        );

        // 4. Environment proxy honored unless bypassed by NO_PROXY or proxy.mode == "off".
        let env_proxy = |key: &str| match key {
            "HTTPS_PROXY" => Some("http://127.0.0.1:9000".to_owned()),
            "NO_PROXY" => Some(".cloudflare.com".to_owned()),
            _ => None,
        };
        assert!(matches!(
            resolve_proxy_for_url(&json!({}), &target, &cipher, &env_proxy).unwrap(),
            ProxyRoute::HttpProxy(_)
        ));
        assert!(matches!(
            resolve_proxy_for_url(&json!({}), &cf_target, &cipher, &env_proxy).unwrap(),
            ProxyRoute::Direct
        ));
        assert!(matches!(
            resolve_proxy_for_url(
                &json!({ "proxy": { "mode": "off" } }),
                &target,
                &cipher,
                &env_proxy
            )
            .unwrap(),
            ProxyRoute::Direct
        ));
    }

    #[test]
    fn kettu_oauth_refresh_rotates_tokens_honors_proxy_and_retries_401_offline() {
        use base64::Engine as _;
        use base64::engine::general_purpose::STANDARD;
        use kettu::{OAuthRefreshTransport, ProxyRoute, with_kettu_token_at};
        use reqwest::Url;

        struct FakeOAuthTransport {
            calls: Mutex<Vec<(String, bool, String)>>,
            responses: Mutex<std::collections::VecDeque<KettuHttpResponse>>,
        }

        impl OAuthRefreshTransport for FakeOAuthTransport {
            fn post_refresh(
                &self,
                endpoint: &Url,
                proxy: &ProxyRoute,
                form_body: &SecretBytes,
            ) -> Result<KettuHttpResponse, SharingError> {
                self.calls.lock().unwrap().push((
                    endpoint.as_str().to_owned(),
                    matches!(proxy, ProxyRoute::HttpProxy(_)),
                    form_body.as_str().unwrap().to_owned(),
                ));
                self.responses
                    .lock()
                    .unwrap()
                    .pop_front()
                    .ok_or_else(|| SharingError::new(SharingFailure::Network))
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let remote = dir.path().join("remote");
        fs::create_dir_all(&remote).unwrap();
        let cipher = MockCipher {
            enabled: AtomicBool::new(true),
        };
        let sealed_initial = STANDARD.encode(cipher.encrypt(b"refresh-v1").unwrap());
        fs::write(
            remote.join("account.json"),
            serde_json::to_vec(&json!({
                "version": 1,
                "profile": {
                    "id": KEY_A,
                    "email": "private@example.invalid",
                    "name": "Ada",
                    "avatarUrl": null
                },
                "subscription": "free",
                "token": sealed_initial,
                "encrypted": true,
                "plainText": false
            }))
            .unwrap(),
        )
        .unwrap();

        let transport = FakeOAuthTransport {
            calls: Mutex::new(Vec::new()),
            responses: Mutex::new(std::collections::VecDeque::from([
                KettuHttpResponse {
                    status: 200,
                    body: serde_json::to_vec(&json!({
                        "access_token": "access-v1",
                        "refresh_token": "refresh-v2",
                        "token_type": "Bearer",
                        "expires_in": 3600,
                        "account": { "id": KEY_A }
                    }))
                    .unwrap(),
                },
                KettuHttpResponse {
                    status: 200,
                    body: serde_json::to_vec(&json!({
                        "access_token": "access-v2",
                        "refresh_token": "refresh-v3",
                        "token_type": "Bearer",
                        "expires_in": 3600,
                        "account": { "id": KEY_A }
                    }))
                    .unwrap(),
                },
            ])),
        };
        let manual_proxy = json!({
            "version": 1,
            "cloud": { "enabled": true },
            "networkProxy": { "url": "http://127.0.0.1:8080", "noProxy": "" }
        });
        let no_env = |_: &str| -> Option<String> { None };
        let clock = || 10_000_000i64;
        let base = "https://staging.kettu.sh";

        // First call rotates refresh-v1 -> refresh-v2 and returns access-v1, then retries on 401
        // to rotate refresh-v2 -> refresh-v3 and succeed with access-v2.
        let mut seen = Vec::new();
        let res = with_kettu_token_at(
            dir.path(),
            &manual_proxy,
            base,
            KEY_A,
            true,
            None,
            &cipher,
            Some(&transport),
            &no_env,
            &clock,
            |tok| {
                seen.push(tok.to_owned());
                if tok == "access-v1" {
                    Err(SharingError::unauthorized())
                } else {
                    Ok("published")
                }
            },
        )
        .unwrap();
        assert_eq!(res, "published");
        assert_eq!(seen, vec!["access-v1", "access-v2"]);

        let recorded = transport.calls.lock().unwrap();
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[0].0, "https://staging.kettu.sh/api/oauth/token");
        assert!(recorded[0].1);
        assert!(recorded[0].2.contains("refresh_token=refresh-v1"));
        assert!(recorded[1].2.contains("refresh_token=refresh-v2"));
        drop(recorded);

        // Rotated refresh token persisted encrypted on disk without plaintext leak.
        let on_disk_raw = fs::read_to_string(remote.join("account.json")).unwrap();
        assert!(!on_disk_raw.contains("refresh-v3"));
        assert!(!on_disk_raw.contains("access-v2"));
        let on_disk: Value = serde_json::from_str(&on_disk_raw).unwrap();
        assert_eq!(on_disk["encrypted"], json!(true));
        assert_eq!(on_disk["plainText"], json!(false));
        let opened = cipher
            .decrypt(&STANDARD.decode(on_disk["token"].as_str().unwrap()).unwrap())
            .unwrap();
        assert_eq!(opened, b"refresh-v3");

        // Subsequent call reuses cached access-v2 without hitting OAuth refresh again.
        let cached = with_kettu_token_at(
            dir.path(),
            &manual_proxy,
            base,
            KEY_A,
            true,
            None,
            &cipher,
            Some(&transport),
            &no_env,
            &clock,
            |tok| Ok(tok.to_owned()),
        )
        .unwrap();
        assert_eq!(cached, "access-v2");
        assert_eq!(transport.calls.lock().unwrap().len(), 2);
    }

    #[test]
    fn kettu_oauth_hookup_handles_owner_mismatch_revoked_grant_and_custom_token_retry() {
        use kettu::{
            OAuthRefreshTransport, ProxyRoute, with_kettu_token_at, with_kettu_token_using,
        };
        use reqwest::Url;

        struct RetryTokenProvider {
            calls: Mutex<Vec<bool>>,
        }

        impl KettuTokenProvider for RetryTokenProvider {
            fn access_token(
                &self,
                _profile: &Path,
                _raw_settings: &Value,
                _expected_account_id: &str,
                force_refresh: bool,
            ) -> Result<SecretBytes, SharingError> {
                self.calls.lock().unwrap().push(force_refresh);
                let tok = if force_refresh {
                    "fresh-tok"
                } else {
                    "stale-tok"
                };
                Ok(SecretBytes::new(tok.as_bytes().to_vec()))
            }
        }

        struct RevokedTransport;

        impl OAuthRefreshTransport for RevokedTransport {
            fn post_refresh(
                &self,
                _endpoint: &Url,
                _proxy: &ProxyRoute,
                _form_body: &SecretBytes,
            ) -> Result<KettuHttpResponse, SharingError> {
                Ok(KettuHttpResponse {
                    status: 400,
                    body: serde_json::to_vec(&json!({ "error": "invalid_grant" })).unwrap(),
                })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let remote = dir.path().join("remote");
        fs::create_dir_all(&remote).unwrap();
        fs::write(
            remote.join("account.json"),
            serde_json::to_vec(&json!({
                "version": 1,
                "profile": {
                    "id": KEY_A,
                    "email": "private@example.invalid",
                    "name": "Ada",
                    "avatarUrl": null
                },
                "subscription": "free",
                "token": "refresh-plaintext-token",
                "encrypted": false,
                "plainText": true
            }))
            .unwrap(),
        )
        .unwrap();

        let cloud_on = json!({ "version": 1, "cloud": { "enabled": true } });
        // Different expected account -> OtherAccount (never SignedOut).
        let mismatch = with_kettu_token_using(dir.path(), &cloud_on, KEY_B, true, None, |_| {
            Ok::<_, SharingError>(())
        })
        .unwrap_err();
        assert_eq!(mismatch.failure, SharingFailure::OtherAccount);

        // Unread settings fail closed with Unavailable before touching network.
        let unread = json!({ "version": 1, "unread": true, "cloud": { "enabled": true } });
        let unread_err = with_kettu_token_using(dir.path(), &unread, KEY_A, true, None, |_| {
            Ok::<_, SharingError>(())
        })
        .unwrap_err();
        assert_eq!(unread_err.failure, SharingFailure::Unavailable);

        // Revoked refresh grant -> SignedOut cleanly without altering account.json.
        let cipher = MockCipher {
            enabled: AtomicBool::new(true),
        };
        let no_env = |_: &str| -> Option<String> { None };
        let clock = || 10_000_000i64;
        let revoked = with_kettu_token_at(
            dir.path(),
            &cloud_on,
            "https://staging.kettu.sh",
            KEY_A,
            true,
            None,
            &cipher,
            Some(&RevokedTransport),
            &no_env,
            &clock,
            |_| Ok::<_, SharingError>(()),
        )
        .unwrap_err();
        assert_eq!(revoked.failure, SharingFailure::SignedOut);

        // Custom KettuTokenProvider hook handles 401 unauthorized with single forced refresh retry.
        let manual_proxy = json!({
            "version": 1,
            "cloud": { "enabled": true },
            "proxy": { "mode": "manual", "url": "http://127.0.0.1:8080" }
        });
        let provider = RetryTokenProvider {
            calls: Mutex::new(Vec::new()),
        };
        let mut seen_tokens = Vec::new();
        let out = with_kettu_token_using(
            dir.path(),
            &manual_proxy,
            KEY_A,
            true,
            Some(&provider),
            |tok| {
                seen_tokens.push(tok.to_owned());
                if tok == "stale-tok" {
                    Err(SharingError::unauthorized())
                } else {
                    Ok("ok")
                }
            },
        )
        .unwrap();
        assert_eq!(out, "ok");
        assert_eq!(seen_tokens, vec!["stale-tok", "fresh-tok"]);
        assert_eq!(*provider.calls.lock().unwrap(), vec![false, true]);
    }

    #[test]
    fn cloudflare_worker_publish_update_existing_and_rollback_pending_cleanup_offline() {
        use cloudflare::{
            CloudflareRequestSpec, artifact_file_type, asset_hash, headers_file, page_headers,
            worker_name_from_bytes,
        };

        // Deterministically check worker_name, asset_hash, headers, and MIME lookup.
        let w = worker_name_from_bytes(&[0u8; 10]);
        assert_eq!(w, "ob-aaaaaaaaaaaaaaaa");
        assert!(store::is_cloudflare_worker(&w));
        assert_eq!(asset_hash("YWJj", "html").len(), 32);
        assert_eq!(artifact_file_type("index.html"), "text/html; charset=utf-8");
        assert_eq!(artifact_file_type("images/a.png"), "image/png");
        let hdrs = headers_file(&page_headers());
        assert!(hdrs.contains("frame-ancestors 'self'"));
        assert!(hdrs.contains("X-Robots-Tag: noindex"));

        struct ScriptedCfTransport {
            calls: Mutex<Vec<(String, String)>>,
            fail_subdomain: AtomicBool,
            fail_delete: AtomicBool,
            existing_ids: Mutex<Vec<String>>,
        }

        impl CloudflareTransport for ScriptedCfTransport {
            fn request(
                &self,
                method: &str,
                url: &str,
                token: &str,
                cancelled: &AtomicBool,
            ) -> Result<RawHttpResponse, SharingError> {
                self.send(
                    CloudflareRequestSpec {
                        method,
                        url,
                        token,
                        body: None,
                        timeout_ms: 30_000,
                    },
                    cancelled,
                )
            }

            fn send(
                &self,
                spec: CloudflareRequestSpec<'_>,
                _cancelled: &AtomicBool,
            ) -> Result<RawHttpResponse, SharingError> {
                cloudflare::validate_cloudflare_url(spec.url)?;
                self.calls
                    .lock()
                    .unwrap()
                    .push((spec.method.to_owned(), spec.url.to_owned()));
                if spec.method == "POST" && spec.url.ends_with("/assets-upload-session") {
                    let body: Value =
                        serde_json::from_slice(&spec.body.as_ref().unwrap().1).unwrap();
                    let manifest = body["manifest"].as_object().unwrap();
                    assert!(manifest.contains_key("/index.html"));
                    assert!(manifest.contains_key("/_headers"));
                    let hashes: Vec<Value> = manifest.values().map(|v| v["hash"].clone()).collect();
                    return Ok(RawHttpResponse {
                        status: 200,
                        body: serde_json::to_vec(&json!({
                            "success": true,
                            "result": { "jwt": "session-jwt", "buckets": [hashes] }
                        }))
                        .unwrap(),
                    });
                }
                if spec.method == "POST" && spec.url.contains("/workers/assets/upload?base64=true")
                {
                    assert_eq!(spec.token, "session-jwt");
                    return Ok(RawHttpResponse {
                        status: 200,
                        body: serde_json::to_vec(&json!({
                            "success": true,
                            "result": { "jwt": "completion-jwt" }
                        }))
                        .unwrap(),
                    });
                }
                if spec.method == "PUT" && spec.url.contains("/workers/scripts/") {
                    assert_eq!(spec.token, TEST_TOKEN);
                    let raw = std::str::from_utf8(&spec.body.as_ref().unwrap().1).unwrap();
                    assert!(raw.contains("completion-jwt"));
                    assert!(raw.contains("env.ASSETS.fetch(request)"));
                    return Ok(RawHttpResponse {
                        status: 200,
                        body: serde_json::to_vec(&json!({ "success": true, "result": {} }))
                            .unwrap(),
                    });
                }
                if spec.method == "POST" && spec.url.ends_with("/subdomain") {
                    if self.fail_subdomain.load(Ordering::Acquire) {
                        return Ok(RawHttpResponse {
                            status: 500,
                            body: serde_json::to_vec(&json!({
                                "success": false,
                                "errors": [{ "code": 500, "message": "boom" }]
                            }))
                            .unwrap(),
                        });
                    }
                    return Ok(RawHttpResponse {
                        status: 200,
                        body: serde_json::to_vec(&json!({ "success": true, "result": {} }))
                            .unwrap(),
                    });
                }
                if spec.method == "DELETE" && spec.url.contains("/workers/scripts/") {
                    if self.fail_delete.load(Ordering::Acquire) {
                        return Err(SharingError::new(SharingFailure::Network));
                    }
                    return Ok(RawHttpResponse {
                        status: 200,
                        body: serde_json::to_vec(&json!({ "success": true, "result": {} }))
                            .unwrap(),
                    });
                }
                if spec.method == "GET" && spec.url.ends_with("/workers/scripts") {
                    let scripts: Vec<Value> = self
                        .existing_ids
                        .lock()
                        .unwrap()
                        .iter()
                        .map(|id| json!({ "id": id }))
                        .collect();
                    return Ok(RawHttpResponse {
                        status: 200,
                        body: serde_json::to_vec(&json!({
                            "success": true,
                            "result": scripts,
                            "result_info": { "total_pages": 1 }
                        }))
                        .unwrap(),
                    });
                }
                Err(SharingError::new(SharingFailure::Failed))
            }
        }

        let cancel = AtomicBool::new(false);
        let files = vec![kettu::PageFile {
            path: "index.html".to_owned(),
            bytes: b"<p>hello</p>".to_vec(),
        }];

        // 1. Rejects artifact containing reserved `_headers` file before any network call.
        let bad_files = vec![kettu::PageFile {
            path: "_headers".to_owned(),
            bytes: b"/*\n".to_vec(),
        }];
        let transport = ScriptedCfTransport {
            calls: Mutex::new(Vec::new()),
            fail_subdomain: AtomicBool::new(false),
            fail_delete: AtomicBool::new(false),
            existing_ids: Mutex::new(vec![w.clone()]),
        };
        let mut before_called = false;
        let err = publish_worker(
            &transport,
            TEST_TOKEN,
            KEY_A,
            "studio",
            &bad_files,
            Some(&w),
            false,
            &cancel,
            &mut |_| {
                before_called = true;
                Ok(())
            },
            &mut |_| {},
        )
        .unwrap_err();
        assert_eq!(err.failure(), SharingFailure::Failed);
        assert!(!before_called);
        assert!(transport.calls.lock().unwrap().is_empty());

        // 2. Full publish + update + existing_workers check.
        let mut persisted_ref = None;
        let published = publish_worker(
            &transport,
            TEST_TOKEN,
            KEY_A,
            "studio",
            &files,
            Some(&w),
            false,
            &cancel,
            &mut |ref_id| {
                persisted_ref = Some(ref_id.to_owned());
                Ok(())
            },
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(persisted_ref.as_deref(), Some(w.as_str()));
        assert_eq!(published.url, format!("https://{w}.studio.workers.dev/"));
        assert_eq!(published.access, ShareAccess::Public);

        update_worker(&transport, TEST_TOKEN, KEY_A, &w, &files, &cancel).unwrap();
        let kept = existing_workers(&transport, TEST_TOKEN, KEY_A, &[w.as_str()], &cancel).unwrap();
        assert!(kept.contains(&w));

        // 3. Subdomain failure + rollback failure surfaces RollbackFailed with Worker ref.
        transport.fail_subdomain.store(true, Ordering::Release);
        transport.fail_delete.store(true, Ordering::Release);
        let rollback_err = publish_worker(
            &transport,
            TEST_TOKEN,
            KEY_A,
            "studio",
            &files,
            Some(&w),
            false,
            &cancel,
            &mut |_| Ok(()),
            &mut |_| {},
        )
        .unwrap_err();
        match rollback_err {
            CloudflarePublishError::RollbackFailed { worker, .. } => assert_eq!(worker, w),
            other => panic!("expected RollbackFailed, got {other:?}"),
        }
    }

    #[test]
    fn engine_publish_typed_artifact_reconcile_and_sync_cloudflare_offline() {
        use cloudflare::CloudflareRequestSpec;

        struct FullCfTransport {
            workers: Mutex<HashSet<String>>,
            multi_account: AtomicBool,
            fail_subdomain_once: AtomicBool,
            fail_delete_once: AtomicBool,
        }

        impl CloudflareTransport for FullCfTransport {
            fn request(
                &self,
                method: &str,
                url: &str,
                token: &str,
                cancelled: &AtomicBool,
            ) -> Result<RawHttpResponse, SharingError> {
                self.send(
                    CloudflareRequestSpec {
                        method,
                        url,
                        token,
                        body: None,
                        timeout_ms: 30_000,
                    },
                    cancelled,
                )
            }

            fn send(
                &self,
                spec: CloudflareRequestSpec<'_>,
                _cancelled: &AtomicBool,
            ) -> Result<RawHttpResponse, SharingError> {
                if spec.method == "GET" && spec.url.contains("/accounts?per_page=") {
                    let result = if self.multi_account.load(Ordering::Acquire) {
                        json!([{ "id": KEY_A, "name": "A" }, { "id": KEY_B, "name": "B" }])
                    } else {
                        json!([{ "id": KEY_A, "name": "Solo" }])
                    };
                    return Ok(RawHttpResponse {
                        status: 200,
                        body: serde_json::to_vec(&json!({ "success": true, "result": result }))
                            .unwrap(),
                    });
                }
                if spec.method == "GET" && spec.url.ends_with("/workers/subdomain") {
                    return Ok(RawHttpResponse {
                        status: 200,
                        body: serde_json::to_vec(&json!({
                            "success": true,
                            "result": { "subdomain": "studio" }
                        }))
                        .unwrap(),
                    });
                }
                if spec.method == "POST" && spec.url.ends_with("/assets-upload-session") {
                    return Ok(RawHttpResponse {
                        status: 200,
                        body: serde_json::to_vec(&json!({
                            "success": true,
                            "result": { "jwt": "done-jwt", "buckets": [] }
                        }))
                        .unwrap(),
                    });
                }
                if spec.method == "PUT" && spec.url.contains("/workers/scripts/") {
                    let worker = spec.url.rsplit('/').next().unwrap().to_owned();
                    self.workers.lock().unwrap().insert(worker);
                    return Ok(RawHttpResponse {
                        status: 200,
                        body: serde_json::to_vec(&json!({ "success": true, "result": {} }))
                            .unwrap(),
                    });
                }
                if spec.method == "POST" && spec.url.ends_with("/subdomain") {
                    if self.fail_subdomain_once.swap(false, Ordering::AcqRel) {
                        return Ok(RawHttpResponse {
                            status: 500,
                            body: serde_json::to_vec(&json!({
                                "success": false,
                                "errors": [{ "code": 500, "message": "err" }]
                            }))
                            .unwrap(),
                        });
                    }
                    return Ok(RawHttpResponse {
                        status: 200,
                        body: serde_json::to_vec(&json!({ "success": true, "result": {} }))
                            .unwrap(),
                    });
                }
                if spec.method == "DELETE" && spec.url.contains("/workers/scripts/") {
                    if self.fail_delete_once.swap(false, Ordering::AcqRel) {
                        return Err(SharingError::new(SharingFailure::Network));
                    }
                    let worker = spec.url.rsplit('/').next().unwrap();
                    self.workers.lock().unwrap().remove(worker);
                    return Ok(RawHttpResponse {
                        status: 200,
                        body: serde_json::to_vec(&json!({ "success": true, "result": {} }))
                            .unwrap(),
                    });
                }
                if spec.method == "GET" && spec.url.ends_with("/workers/scripts") {
                    let scripts: Vec<Value> = self
                        .workers
                        .lock()
                        .unwrap()
                        .iter()
                        .map(|id| json!({ "id": id }))
                        .collect();
                    return Ok(RawHttpResponse {
                        status: 200,
                        body: serde_json::to_vec(&json!({
                            "success": true,
                            "result": scripts,
                            "result_info": { "total_pages": 1 }
                        }))
                        .unwrap(),
                    });
                }
                Err(SharingError::new(SharingFailure::Failed))
            }
        }

        struct LocalCfDeps {
            cf: Arc<FullCfTransport>,
            cipher: MockCipher,
            clipboard: MockClipboard,
            provider: viewers::StaticViewerAssets,
            rasterizer: FakePngRasterizer,
            list_empty: AtomicBool,
        }

        struct SharedCf(Arc<FullCfTransport>);
        impl CloudflareTransport for SharedCf {
            fn request(
                &self,
                method: &str,
                url: &str,
                token: &str,
                cancelled: &AtomicBool,
            ) -> Result<RawHttpResponse, SharingError> {
                self.0.request(method, url, token, cancelled)
            }
            fn send(
                &self,
                spec: CloudflareRequestSpec<'_>,
                cancelled: &AtomicBool,
            ) -> Result<RawHttpResponse, SharingError> {
                self.0.send(spec, cancelled)
            }
        }

        impl RuntimeDeps for LocalCfDeps {
            fn now_ms(&self) -> u64 {
                2_000_000
            }
            fn kettu_base(&self) -> String {
                "https://example.invalid".to_owned()
            }
            fn kettu_account(
                &self,
                _profile: &Path,
                _cloud_enabled: bool,
            ) -> Result<Option<KettuAccountInfo>, &'static str> {
                Ok(None)
            }
            fn cipher(&self) -> &dyn CredentialCipher {
                &self.cipher
            }
            fn clipboard(&self) -> &dyn ClipboardCopy {
                &self.clipboard
            }
            fn cloudflare_transport(
                &self,
                _raw_settings: &Value,
            ) -> Result<Box<dyn CloudflareTransport>, SharingError> {
                Ok(Box::new(SharedCf(Arc::clone(&self.cf))))
            }
            fn with_kettu(
                &self,
                _profile: &Path,
                _raw_settings: &Value,
                _account_id: &str,
                _cloud_enabled: bool,
                _call: &mut dyn FnMut(
                    &dyn KettuTransport,
                    &str,
                    &str,
                ) -> Result<Value, SharingError>,
            ) -> Result<Value, SharingError> {
                Err(SharingError::new(SharingFailure::SignedOut))
            }
            fn list_artifacts(&self, profile: &Path) -> Option<Vec<ArtifactBrief>> {
                if self.list_empty.load(Ordering::Acquire) {
                    Some(Vec::new())
                } else {
                    list_local_artifacts(profile)
                }
            }
            fn read_artifact_bundle(
                &self,
                profile: &Path,
                _raw_settings: &Value,
                id: &str,
                version: u64,
                active_account_id: Option<&str>,
            ) -> Result<LocalArtifactBundle, SharingFailure> {
                let ctx = ArtifactBundleContext {
                    active_account_id,
                    locale: PublishLocale::En,
                    viewer_assets: Some(&self.provider),
                    rasterize_diagram: Some(&self.rasterizer),
                };
                read_local_artifact_bundle(profile, id, version, &ctx)
            }
            fn claim_owner(&self, _profile: &Path, _id: &str, _account_id: &str) {}
        }

        let dir = tempfile::tempdir().unwrap();
        let conn = init_test_artifact_db(dir.path());
        insert_test_artifact(
            dir.path(),
            &conn,
            DIAG_ART_ID,
            "/proj",
            "Arch",
            1,
            None,
            Some(("diagram", 1)),
            &[(
                "diagram.json",
                br#"{"format":1,"pages":[{"id":"p1","name":"Main","nodes":[{"id":"a","shape":"step","text":"API"}],"edges":[]}]}"#,
            )],
        );
        let md = format!("# Doc\n\n![Arch](kettu://artifact/{DIAG_ART_ID})\n");
        insert_test_artifact(
            dir.path(),
            &conn,
            DOC_ART_ID,
            "/proj",
            "Spec",
            1,
            None,
            Some(("document", 1)),
            &[("document.md", md.as_bytes())],
        );
        drop(conn);

        let cf = Arc::new(FullCfTransport {
            workers: Mutex::new(HashSet::new()),
            multi_account: AtomicBool::new(true),
            fail_subdomain_once: AtomicBool::new(true),
            fail_delete_once: AtomicBool::new(true),
        });
        let deps = LocalCfDeps {
            cf: Arc::clone(&cf),
            cipher: MockCipher {
                enabled: AtomicBool::new(true),
            },
            clipboard: MockClipboard {
                copied: Mutex::new(Vec::new()),
            },
            provider: static_viewer_provider(),
            rasterizer: FakePngRasterizer::valid(),
            list_empty: AtomicBool::new(false),
        };
        let settings = json!({ "version": 1, "cloud": { "enabled": false } });
        let cancel = AtomicBool::new(false);
        let mut engine = Engine::default();

        // 1. sync_cloudflare_token refuses silently choosing from a multi-account token.
        assert_eq!(
            engine
                .sync_cloudflare_token_with(
                    dir.path(),
                    &settings,
                    SyncCloudflareOp::Set(TEST_TOKEN),
                    &cancel,
                    &deps,
                )
                .unwrap_err(),
            CONFLICT
        );
        // Single-account token succeeds and round-trips via Read.
        cf.multi_account.store(false, Ordering::Release);
        let synced = engine
            .sync_cloudflare_token_with(
                dir.path(),
                &settings,
                SyncCloudflareOp::Set(TEST_TOKEN),
                &cancel,
                &deps,
            )
            .unwrap()
            .unwrap();
        assert_eq!(synced.as_str().unwrap(), TEST_TOKEN);
        assert_eq!(
            engine
                .sync_cloudflare_token_with(
                    dir.path(),
                    &settings,
                    SyncCloudflareOp::Read,
                    &cancel,
                    &deps,
                )
                .unwrap()
                .unwrap()
                .as_str()
                .unwrap(),
            TEST_TOKEN
        );

        // 2. First Cloudflare publish fails subdomain + rollback -> persists PendingCleanup.
        let first_err = engine
            .publish_artifact_with(
                dir.path(),
                &settings,
                DOC_ART_ID,
                1,
                SharingTarget::Cloudflare,
                ShareAccess::Public,
                None,
                &cancel,
                &deps,
            )
            .unwrap()
            .unwrap_err();
        assert_eq!(first_err, SharingFailure::Failed);
        assert_eq!(engine.store.pending_cleanups.len(), 1);
        let pending_worker = engine.store.pending_cleanups[0].ref_id.clone();

        // 3. Retry reuses the same pending Worker ref and succeeds with baked diagram PNG.
        let outcome = engine
            .publish_artifact_with(
                dir.path(),
                &settings,
                DOC_ART_ID,
                1,
                SharingTarget::Cloudflare,
                ShareAccess::Public,
                None,
                &cancel,
                &deps,
            )
            .unwrap()
            .unwrap();
        assert!(engine.store.pending_cleanups.is_empty());
        assert_eq!(engine.store.published.len(), 1);
        assert_eq!(engine.store.published[0].ref_id, pending_worker);
        assert!(engine.store.published[0].diagrams_digest.is_some());
        assert_eq!(
            outcome.response["status"]["published"][0]["url"],
            json!(format!("https://{pending_worker}.studio.workers.dev/"))
        );

        // 4. Reconcile forgets Worker when deleted remotely on Cloudflare dashboard.
        cf.workers.lock().unwrap().clear();
        let events = engine
            .reconcile_with(dir.path(), &settings, &cancel, &deps)
            .unwrap();
        assert_eq!(events.len(), 1);
        assert!(engine.store.published.is_empty());
    }
}
