//! Native Managed SSH Servers mutations, import batches, config actions, credential storage,
//! and real non-interactive `ssh_config` host probing.
//!
//! Mirrors `native/desktop/preview/live-ssh.ts`, `native/desktop/preview/live-ssh-trust.ts`,
//! `native/desktop/preview/live-ssh-credential.ts`, `native/desktop/preview/live-ssh-config.ts`,
//! and `src/host-services/ssh-vault.ts`.
//!
//! Invariants:
//! - Preflight validation rejects invalid or restricted requests before any disk or in-memory side effect.
//! - Fails closed on corrupt, newer-version, undecryptable, symlinked, or hardlinked store files.
//! - Never writes plaintext secrets or leaks secret values, raw key paths, or config paths in
//!   responses or diagnostics.
//! - Enforces monotonic `revision` and `expectedRevision` conflict checks across all mutations.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::config::{
    ConfigOpener, SshConfigEnv, SystemConfigOpener, config_file_for_server,
    discover_trusted_ssh_config_set, is_blocked_executable_path, is_local_absolute_config_path,
    list_ssh_config_entries, open_verified_ssh_config, verify_trusted_config_file,
};
use super::keys::{
    ValidatedCredentialUpsert, inspect_selected_key_file, inspection_to_wire,
    list_local_ssh_key_files, validate_credential_input, validate_inline_login,
};
use super::known_hosts::{ssh_known_hosts_file, upsert_kettu_known_host};
use super::probe::{
    CommandRunner, StdSshRunner, apply_probe_results_to_servers, probe_ssh_config_server,
    project_test_result,
};
use super::remote::validate_ssh_runtime_action;
use super::secrets::{SecretCipher, SshCredentialSecret, SshSecretsStore, SystemCipher};
use super::vault::{
    INVALID_REQUEST, MAX_ID_CHARS, MAX_MANAGED_SSH_SERVERS, MAX_NOTE_CHARS, MAX_SAFE_REVISION,
    MAX_SSH_CREDENTIALS, OPERATION_RESTRICTED, REQUEST_FAILED, SECRETS_FILE, VaultDocument,
    check_all_store_paths, check_secrets_metadata, credential_may_store_secret,
    find_duplicate_ssh_server, find_ssh_server_name_conflict, format_known_hosts_host_pattern,
    generate_ssh_server_alias, generate_uuid_v4, is_config_ssh_server, is_deleted, is_safe_string,
    is_valid_host_key_digest, is_valid_ssh_alias, is_valid_ssh_host, is_valid_ssh_port,
    is_valid_ssh_username, is_valid_stored_credential, is_valid_stored_server, json_i64_opt,
    normalize_ssh_groups, normalize_ssh_server_name, now_ms, parse_ssh_csv_batch,
    project_key_review, project_snapshot_from_doc, read_vault_document, server_sign_in_mode,
    validate_jump_chain, write_vault_document,
};

const CONFLICT: &str = "conflict";
const NOT_FOUND: &str = "not_found";
const UNEXPECTED_FIELD: &str = "unexpected_field";
const UNSUPPORTED_OP: &str = "unsupported_op";

const MAX_IMPORT_CACHE_MS: i64 = 10 * 60_000;
const MAX_CSV_BYTES: usize = 65_536;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ImportSource {
    Config,
    Csv,
}

#[derive(Clone, Debug)]
struct ImportCandidate {
    alias: String,
    host: String,
    port: u16,
    username: String,
    groups: Vec<String>,
    tier: &'static str,
    from_config: bool,
    config_file: Option<String>,
    jump_alias: Option<String>,
    already_added: bool,
}

#[derive(Clone, Debug)]
struct CachedImportBatch {
    source: ImportSource,
    token: String,
    revision: u64,
    created_at: i64,
    candidates: Vec<ImportCandidate>,
}

/// Injectable environment for deterministic testing without touching `~/.ssh`, OS keychains,
/// real `ssh` subprocesses, or GUI editors.
pub(crate) struct SshRuntime<'a> {
    pub(crate) cipher: &'a dyn SecretCipher,
    pub(crate) config_env: Option<SshConfigEnv>,
    pub(crate) runner: &'a dyn CommandRunner,
    pub(crate) opener: &'a dyn ConfigOpener,
    pub(crate) now_ms: i64,
}

impl<'a> SshRuntime<'a> {
    fn resolve_config_env(&self) -> Result<SshConfigEnv, &'static str> {
        if let Some(ref env) = self.config_env {
            return Ok(env.clone());
        }
        SshConfigEnv::system()
    }

    fn home_and_platform(&self) -> (Option<PathBuf>, bool) {
        if let Some(ref env) = self.config_env {
            return (Some(env.home.clone()), env.windows);
        }
        (super::keys::user_home_dir(), cfg!(windows))
    }
}

/// Stateful local Managed SSH Servers desktop service.
///
/// Holds ephemeral in-memory `previewCsv` / `discoverConfig` import batches across requests so
/// the desktop broker can serve the complete profile management lifecycle natively in Rust and
/// propagate monotonic revisions back to `Resume.ssh_revision`.
#[derive(Default)]
pub struct Ssh {
    import_batch: Option<CachedImportBatch>,
    dialogue: Option<std::sync::Arc<super::Dialogue>>,
}

impl Ssh {
    /// Only a worker with a live window event route may accept interactive probes.
    pub fn probe_worker(dialogue: std::sync::Arc<super::Dialogue>) -> Self {
        Self {
            import_batch: None,
            dialogue: Some(dialogue),
        }
    }

    pub fn new() -> Self {
        Self::default()
    }

    /// Clears any cached `previewCsv` or `discoverConfig` import batch when vault state advances.
    pub fn clear_import_batch(&mut self) {
        self.import_batch = None;
    }

    /// Returns `true` when an unexpired import batch for `revision` still has unadded candidates
    /// (mirrors `LiveSsh.hasActiveImportBatch`).
    pub fn has_active_import_batch(&mut self, revision: u64) -> bool {
        self.has_active_import_batch_at(revision, now_ms())
    }

    pub(crate) fn has_active_import_batch_at(&mut self, revision: u64, current_ms: i64) -> bool {
        let Some(ref batch) = self.import_batch else {
            return false;
        };
        if batch.revision != revision
            || current_ms.saturating_sub(batch.created_at) > MAX_IMPORT_CACHE_MS
        {
            self.import_batch = None;
            return false;
        }
        batch.candidates.iter().any(|c| !c.already_added)
    }

    /// Dispatches `ssh`, `remote`, `tunnels`, and `hosts` desktop service requests, returning
    /// `(response, next_revision)`.
    pub fn service(
        &mut self,
        profile: &Path,
        service: &str,
        data: &Value,
        revision: u64,
    ) -> Result<(Value, u64), &'static str> {
        let cipher = SystemCipher;
        let runner = StdSshRunner;
        let opener = SystemConfigOpener;
        let runtime = SshRuntime {
            cipher: &cipher,
            config_env: None,
            runner: &runner,
            opener: &opener,
            now_ms: now_ms(),
        };
        self.service_with_runtime(profile, service, data, revision, &runtime)
    }

    /// Dispatches a service request and updates `resume_revision` whenever a mutation advances
    /// the SSH vault revision.
    pub fn handle(
        &mut self,
        profile: &Path,
        service: &str,
        data: &Value,
        resume_revision: &mut Option<u64>,
    ) -> Result<Value, &'static str> {
        let current = resume_revision.unwrap_or(1);
        let (reply, next) = self.service(profile, service, data, current)?;
        if next != current {
            *resume_revision = Some(next);
        }
        Ok(reply)
    }

    pub(crate) fn service_with_runtime(
        &mut self,
        profile: &Path,
        service: &str,
        data: &Value,
        revision: u64,
        runtime: &SshRuntime<'_>,
    ) -> Result<(Value, u64), &'static str> {
        match service {
            "ssh" => self.handle_ssh(profile, data, revision, runtime),
            "remote" => super::remote::handle_remote(data).map(|v| (v, revision)),
            "tunnels" => super::remote::handle_tunnels(data).map(|v| (v, revision)),
            "hosts" => {
                super::remote::handle_hosts_for_profile(profile, data).map(|v| (v, revision))
            }
            _ => Err(UNSUPPORTED_OP),
        }
    }

    fn handle_ssh(
        &mut self,
        profile: &Path,
        data: &Value,
        revision: u64,
        runtime: &SshRuntime<'_>,
    ) -> Result<(Value, u64), &'static str> {
        let raw_body = data.as_object().ok_or(INVALID_REQUEST)?;
        let action = raw_body
            .get("action")
            .and_then(Value::as_str)
            .ok_or(INVALID_REQUEST)?;
        let login_details = match raw_body.get("loginDetails") {
            None => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => return Err(INVALID_REQUEST),
        };

        // Strip top-level `loginDetails` identically to `SshService.handle` in `live-ssh.ts`.
        let mut body = raw_body.clone();
        body.remove("loginDetails");

        match action {
            "get" | "refresh" => {
                check_keys(&body, &["action"])?;
                let snap = read_snapshot_with_runtime(profile, login_details, revision, runtime)?;
                Ok((snap, revision))
            }
            "setEnabled" => {
                self.handle_set_enabled(profile, &body, login_details, revision, runtime)
            }
            "openConfig" => self.handle_open_config(profile, &body, revision, runtime),
            "trustKey" => self.handle_trust_key(profile, &body, login_details, revision, runtime),
            "previewCsv" => self.handle_preview_csv(profile, &body, revision, runtime),
            "importCsv" => self.handle_import_csv(profile, &body, login_details, revision, runtime),
            "discoverConfig" => self.handle_discover_config(profile, &body, revision, runtime),
            "importConfig" => {
                self.handle_import_config(profile, &body, login_details, revision, runtime)
            }
            "upsertServer" => {
                self.handle_upsert_server(profile, &body, login_details, revision, runtime)
            }
            "bulkUpdateServers" => {
                self.handle_bulk_update_servers(profile, &body, login_details, revision, runtime)
            }
            "deleteServer" => {
                self.handle_delete_server(profile, &body, login_details, revision, runtime)
            }
            "deleteServers" => {
                self.handle_delete_servers(profile, &body, login_details, revision, runtime)
            }
            "inspectKeyFile" => self.handle_inspect_key_file(profile, &body, revision, runtime),
            "upsertCredential" => {
                self.handle_upsert_credential(profile, &body, login_details, revision, runtime)
            }
            "deleteCredential" => {
                self.handle_delete_credential(profile, &body, login_details, revision, runtime)
            }
            "listKeyFiles" => self.handle_list_key_files(&body, revision, runtime),
            "probeServers" => {
                self.handle_probe_servers(profile, &body, login_details, revision, runtime)
            }
            "listAgentKeys" => super::probe::managed::list_agent_keys(&body).map(|v| (v, revision)),
            "probeDraft" => {
                if let Some(dialogue) = self.dialogue.as_deref() {
                    super::probe::managed::auxiliary(profile, &body, dialogue, runtime.cipher)
                        .map(|v| (v, revision))
                } else {
                    validate_ssh_runtime_action(action, &body)?;
                    Err(OPERATION_RESTRICTED)
                }
            }
            "cancelDraftProbe" | "claimSignIn" | "answerSignIn" => {
                if let Some(dialogue) = self.dialogue.as_deref() {
                    dialogue
                        .control(&Value::Object(body))
                        .map(|v| (v, revision))
                } else {
                    validate_ssh_runtime_action(action, &body)?;
                    Err(NOT_FOUND)
                }
            }
            "revokeLease" | "stopForward" => {
                validate_ssh_runtime_action(action, &body)?;
                Err(UNSUPPORTED_OP)
            }
            _ => Err(INVALID_REQUEST),
        }
    }

    fn handle_set_enabled(
        &mut self,
        profile: &Path,
        body: &Map<String, Value>,
        login_details: bool,
        revision: u64,
        runtime: &SshRuntime<'_>,
    ) -> Result<(Value, u64), &'static str> {
        check_keys(
            body,
            &["action", "enabled", "confirmed", "expectedRevision"],
        )?;
        let enabled = body
            .get("enabled")
            .and_then(Value::as_bool)
            .ok_or(INVALID_REQUEST)?;
        let expected = optional_revision(body)?;
        check_revision_bounds(revision)?;
        check_all_store_paths(profile)?;
        let mut doc = read_vault_document(profile)?;
        let (encrypted_secrets, plain_text_secrets) =
            check_secrets_metadata(&profile.join(SECRETS_FILE), runtime.cipher.can_encrypt())?;
        check_expected_revision(expected, revision)?;

        if doc.enabled != enabled {
            doc.enabled = enabled;
            write_vault_document(profile, &doc)?;
        }
        let next_rev = bump_revision(revision)?;
        self.import_batch = None;
        let snap = project_snapshot_from_doc(
            profile,
            &doc,
            login_details,
            runtime.now_ms,
            encrypted_secrets,
            plain_text_secrets,
            next_rev,
        )?;
        Ok((snap, next_rev))
    }

    fn handle_open_config(
        &mut self,
        profile: &Path,
        body: &Map<String, Value>,
        revision: u64,
        runtime: &SshRuntime<'_>,
    ) -> Result<(Value, u64), &'static str> {
        check_keys(
            body,
            &["action", "serverId", "confirmed", "expectedRevision"],
        )?;
        let server_id = require_non_empty_safe_str(body.get("serverId"), MAX_ID_CHARS)?;
        let expected = optional_revision(body)?;
        check_revision_bounds(revision)?;
        check_all_store_paths(profile)?;
        let doc = read_vault_document(profile)?;
        let _ = check_secrets_metadata(&profile.join(SECRETS_FILE), runtime.cipher.can_encrypt())?;
        check_expected_revision(expected, revision)?;

        let server = find_active_server(&doc.servers, server_id).ok_or(NOT_FOUND)?;
        if !is_config_ssh_server(server) {
            return Err(OPERATION_RESTRICTED);
        }
        let env = runtime
            .resolve_config_env()
            .map_err(|_| OPERATION_RESTRICTED)?;
        let file = config_file_for_server(server, &env)?;
        let outcome = open_verified_ssh_config(&file, env.windows, runtime.opener)?;
        Ok((json!({ "result": outcome }), revision))
    }

    fn handle_trust_key(
        &mut self,
        profile: &Path,
        body: &Map<String, Value>,
        login_details: bool,
        revision: u64,
        runtime: &SshRuntime<'_>,
    ) -> Result<(Value, u64), &'static str> {
        check_keys(
            body,
            &[
                "action",
                "serverId",
                "algorithm",
                "fingerprint",
                "expected",
                "confirmed",
                "expectedRevision",
            ],
        )?;
        let expected_rev = optional_revision(body)?;
        let server_id = require_non_empty_safe_str(body.get("serverId"), MAX_ID_CHARS)?;
        let algorithm = require_safe_str(body.get("algorithm"), 128)?;
        let fingerprint = require_safe_str(body.get("fingerprint"), 64)?;
        let expected_fp = match body.get("expected") {
            Some(Value::Null) => None,
            Some(Value::String(s)) if is_safe_string(s, 64) => Some(s.as_str()),
            _ => return Err(INVALID_REQUEST),
        };

        check_revision_bounds(revision)?;
        check_all_store_paths(profile)?;
        let mut doc = read_vault_document(profile)?;
        let (encrypted_secrets, plain_text_secrets) =
            check_secrets_metadata(&profile.join(SECRETS_FILE), runtime.cipher.can_encrypt())?;
        check_expected_revision(expected_rev, revision)?;

        let idx = find_active_server_index(&doc.servers, server_id).ok_or(NOT_FOUND)?;
        let server = doc.servers[idx].as_object().ok_or(NOT_FOUND)?;
        let sign_in = server_sign_in_mode(server);
        let host = server
            .get("host")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let port_u16 = json_i64_opt(server.get("port")).and_then(|p| u16::try_from(p).ok());

        if let Some(observed) = project_key_review(server, sign_in, &host, port_u16) {
            let obs_algo = observed.get("algorithm").and_then(Value::as_str);
            let obs_fp = observed.get("fingerprint").and_then(Value::as_str);
            let obs_exp = observed.get("expected").and_then(Value::as_str);
            if obs_algo != Some(algorithm) || obs_fp != Some(fingerprint) || obs_exp != expected_fp
            {
                return Err(CONFLICT);
            }
        } else {
            let has_existing_key = server.get("hostKey").is_some_and(|v| !v.is_null());
            if has_existing_key
                || expected_fp.is_some()
                || !is_valid_host_key_digest(algorithm, fingerprint)
            {
                return Err(CONFLICT);
            }
        }

        let now = runtime.now_ms;
        if sign_in == "ssh_config" {
            let offered = server
                .get("lastCheck")
                .and_then(Value::as_object)
                .and_then(|c| c.get("offeredKey"))
                .and_then(Value::as_object);
            let pub_b64 = offered
                .and_then(|o| o.get("publicKeyBase64"))
                .and_then(Value::as_str)
                .ok_or(REQUEST_FAILED)?
                .to_owned();
            let host_pattern = offered
                .and_then(|o| o.get("hostPattern"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| format_known_hosts_host_pattern(&host, port_u16.unwrap_or(22)));
            let kh_file = ssh_known_hosts_file(profile);
            let (saved_algo, saved_fp) = upsert_kettu_known_host(
                &kh_file,
                &host_pattern,
                algorithm,
                &pub_b64,
                expected_fp.is_some(),
            )?;
            let server_mut = doc.servers[idx].as_object_mut().ok_or(REQUEST_FAILED)?;
            server_mut.insert(
                "hostKey".to_owned(),
                json!({
                    "algorithm": saved_algo,
                    "fingerprint": saved_fp,
                    "verifiedAt": now,
                    "trustSource": "kettu_known_hosts",
                    "trustedFile": kh_file.to_string_lossy(),
                }),
            );
            clear_host_key_review_check(server_mut);
            server_mut.insert("updatedAt".to_owned(), Value::from(now));
        } else {
            let server_mut = doc.servers[idx].as_object_mut().ok_or(REQUEST_FAILED)?;
            server_mut.insert(
                "hostKey".to_owned(),
                json!({
                    "algorithm": algorithm,
                    "fingerprint": fingerprint,
                    "verifiedAt": now,
                    "trustSource": "vault",
                }),
            );
            clear_host_key_review_check(server_mut);
            server_mut.insert("updatedAt".to_owned(), Value::from(now));
        }

        write_vault_document(profile, &doc)?;
        let next_rev = bump_revision(revision)?;
        self.import_batch = None;
        let snap = project_snapshot_from_doc(
            profile,
            &doc,
            login_details,
            now,
            encrypted_secrets,
            plain_text_secrets,
            next_rev,
        )?;
        Ok((snap, next_rev))
    }

    fn handle_preview_csv(
        &mut self,
        profile: &Path,
        body: &Map<String, Value>,
        revision: u64,
        runtime: &SshRuntime<'_>,
    ) -> Result<(Value, u64), &'static str> {
        check_keys(body, &["action", "text"])?;
        let text = body
            .get("text")
            .and_then(Value::as_str)
            .ok_or(INVALID_REQUEST)?;
        if text.trim().is_empty() || text.len() > MAX_CSV_BYTES || text.contains('\0') {
            return Err(INVALID_REQUEST);
        }

        check_revision_bounds(revision)?;
        check_all_store_paths(profile)?;
        let doc = read_vault_document(profile)?;
        let _ = check_secrets_metadata(&profile.join(SECRETS_FILE), runtime.cipher.can_encrypt())?;

        self.import_batch = None;
        let existing_aliases: HashSet<String> = active_servers(&doc.servers)
            .filter_map(|s| s.get("alias").and_then(Value::as_str))
            .map(str::to_lowercase)
            .collect();
        let active_count = doc.active_server_count();
        let parsed = parse_ssh_csv_batch(text, &existing_aliases);
        let ready_candidates: Vec<ImportCandidate> = parsed
            .candidates
            .iter()
            .filter(|c| !c.already_added)
            .map(|c| ImportCandidate {
                alias: c.alias.clone(),
                host: c.host.clone(),
                port: c.port,
                username: c.username.clone(),
                groups: c.groups.clone(),
                tier: c.tier,
                from_config: false,
                config_file: None,
                jump_alias: None,
                already_added: false,
            })
            .collect();
        if ready_candidates.len() + active_count > MAX_MANAGED_SSH_SERVERS {
            return Err(INVALID_REQUEST);
        }

        let token = format!("ssh_csv_{}", generate_uuid_v4()?);
        let ready = ready_candidates.len();
        let skipped = parsed.candidates.len() - ready;
        if ready > 0 {
            self.import_batch = Some(CachedImportBatch {
                source: ImportSource::Csv,
                token: token.clone(),
                revision,
                created_at: runtime.now_ms,
                candidates: ready_candidates,
            });
        }
        let errors: Vec<Value> = parsed
            .errors
            .into_iter()
            .take(4)
            .map(|e| json!({ "line": e.line, "code": e.code }))
            .collect();

        Ok((
            json!({
                "importToken": if ready > 0 { Value::String(token) } else { Value::Null },
                "revision": revision,
                "ready": ready,
                "skipped": skipped,
                "errors": errors,
            }),
            revision,
        ))
    }

    fn handle_import_csv(
        &mut self,
        profile: &Path,
        body: &Map<String, Value>,
        login_details: bool,
        revision: u64,
        runtime: &SshRuntime<'_>,
    ) -> Result<(Value, u64), &'static str> {
        check_keys(
            body,
            &[
                "action",
                "importToken",
                "credentialId",
                "inlineLogin",
                "confirmed",
                "expectedRevision",
            ],
        )?;
        let expected_rev = optional_revision(body)?;
        let token = require_safe_str(body.get("importToken"), MAX_ID_CHARS)?;
        if !token.starts_with("ssh_csv_") {
            return Err(INVALID_REQUEST);
        }
        let credential_id = match body.get("credentialId") {
            None | Some(Value::Null) => None,
            Some(v) => Some(require_trimmed_non_empty_safe_str(Some(v), MAX_ID_CHARS)?),
        };
        let inline_login = match body.get("inlineLogin") {
            None => None,
            Some(Value::Object(map)) => Some(map),
            Some(_) => return Err(INVALID_REQUEST),
        };

        check_revision_bounds(revision)?;
        check_all_store_paths(profile)?;
        let mut doc = read_vault_document(profile)?;
        let (encrypted_secrets, mut plain_text_secrets) =
            check_secrets_metadata(&profile.join(SECRETS_FILE), runtime.cipher.can_encrypt())?;
        check_expected_revision(expected_rev, revision)?;

        let batch = self
            .import_batch
            .as_ref()
            .filter(|b| {
                b.source == ImportSource::Csv
                    && b.token == token
                    && b.revision == revision
                    && runtime.now_ms.saturating_sub(b.created_at) <= MAX_IMPORT_CACHE_MS
            })
            .cloned()
            .ok_or(CONFLICT)?;

        if credential_id.is_some() && inline_login.is_some() {
            return Err(INVALID_REQUEST);
        }
        if let Some(cid) = credential_id
            && find_active_credential(&doc.credentials, cid).is_none()
        {
            return Err(INVALID_REQUEST);
        }

        let mut resolved_cred_id = credential_id.map(str::to_owned);
        let mut created_cred_id: Option<String> = None;
        let mut secrets_store: Option<SshSecretsStore> = None;
        let mut secret_rollback: Option<SecretRollback> = None;

        if let Some(inline_map) = inline_login {
            if doc.active_credential_count() >= MAX_SSH_CREDENTIALS {
                return Err(OPERATION_RESTRICTED);
            }
            let (home, windows) = runtime.home_and_platform();
            let (mode, validated) = validate_inline_login(
                inline_map,
                None,
                None,
                runtime.cipher.can_encrypt(),
                home.as_deref(),
                windows,
            )?;
            if mode != "create" {
                return Err(INVALID_REQUEST);
            }
            let mut store = SshSecretsStore::load(profile, runtime.cipher)?;
            let outcome = apply_validated_credential_to_doc(
                profile,
                &mut doc,
                &mut store,
                runtime.cipher,
                validated,
                runtime.now_ms,
            )?;
            plain_text_secrets = store.is_plain_text();
            created_cred_id = Some(outcome.id.clone());
            resolved_cred_id = Some(outcome.id);
            secret_rollback = outcome.rollback;
            secrets_store = Some(store);
        }

        let (imported_ids, skipped_count) = import_candidates_into_doc(
            &mut doc,
            &batch.candidates,
            ImportOptions {
                tier: None,
                sign_in: Some("credential"),
                credential_id: resolved_cred_id.as_deref(),
                group: None,
            },
            None,
            runtime.now_ms,
        )?;

        if let Err(err) = write_vault_document(profile, &doc) {
            if let (Some(mut store), Some(rb)) = (secrets_store, secret_rollback) {
                rb.restore(profile, &mut store, runtime.cipher);
            }
            return Err(err);
        }

        let next_rev = bump_revision(revision)?;
        self.import_batch = None;
        let mut snap = project_snapshot_from_doc(
            profile,
            &doc,
            login_details,
            runtime.now_ms,
            encrypted_secrets,
            plain_text_secrets,
            next_rev,
        )?;
        if let Some(obj) = snap.as_object_mut() {
            obj.insert("importedCount".to_owned(), Value::from(imported_ids.len()));
            obj.insert("skippedCount".to_owned(), Value::from(skipped_count));
            obj.insert(
                "importedIds".to_owned(),
                Value::Array(imported_ids.into_iter().map(Value::String).collect()),
            );
            if let Some(cid) = created_cred_id {
                obj.insert("credentialId".to_owned(), Value::String(cid));
            }
        }
        Ok((snap, next_rev))
    }

    fn handle_discover_config(
        &mut self,
        profile: &Path,
        body: &Map<String, Value>,
        revision: u64,
        runtime: &SshRuntime<'_>,
    ) -> Result<(Value, u64), &'static str> {
        check_keys(body, &["action"])?;
        check_revision_bounds(revision)?;
        check_all_store_paths(profile)?;
        let doc = read_vault_document(profile)?;
        let _ = check_secrets_metadata(&profile.join(SECRETS_FILE), runtime.cipher.can_encrypt())?;

        let env = runtime.resolve_config_env()?;
        let entries = list_ssh_config_entries(&env, runtime.runner)?;
        let existing_aliases: HashSet<String> = active_servers(&doc.servers)
            .filter_map(|s| s.get("alias").and_then(Value::as_str))
            .map(str::to_lowercase)
            .collect();

        let mut candidates = Vec::new();
        let mut wire_candidates = Vec::new();
        for entry in entries {
            if !is_valid_ssh_alias(&entry.alias)
                || !is_valid_ssh_host(&entry.resolved.hostname)
                || !is_valid_ssh_username(&entry.resolved.user)
            {
                continue;
            }
            let already_added = existing_aliases.contains(&entry.alias.to_lowercase());
            wire_candidates.push(json!({
                "alias": entry.alias,
                "host": entry.resolved.hostname,
                "port": entry.resolved.port,
                "username": entry.resolved.user,
                "jumpAlias": entry.resolved.proxy_jump,
                "gitOnly": entry.git_only,
                "alreadyAdded": already_added,
            }));
            candidates.push(ImportCandidate {
                alias: entry.alias,
                host: entry.resolved.hostname,
                port: entry.resolved.port,
                username: entry.resolved.user,
                groups: Vec::new(),
                tier: "standard",
                from_config: true,
                config_file: entry.config_file.to_str().map(str::to_owned),
                jump_alias: entry.resolved.proxy_jump,
                already_added,
            });
        }

        let token = format!("ssh_imp_{}", generate_uuid_v4()?);
        self.import_batch = Some(CachedImportBatch {
            source: ImportSource::Config,
            token: token.clone(),
            revision,
            created_at: runtime.now_ms,
            candidates,
        });

        Ok((
            json!({
                "importToken": token,
                "revision": revision,
                "candidates": wire_candidates,
            }),
            revision,
        ))
    }

    fn handle_import_config(
        &mut self,
        profile: &Path,
        body: &Map<String, Value>,
        login_details: bool,
        revision: u64,
        runtime: &SshRuntime<'_>,
    ) -> Result<(Value, u64), &'static str> {
        check_keys(
            body,
            &[
                "action",
                "importToken",
                "aliases",
                "tier",
                "group",
                "confirmed",
                "expectedRevision",
            ],
        )?;
        let expected_rev = optional_revision(body)?;
        let token = require_safe_str(body.get("importToken"), MAX_ID_CHARS)?;
        if !token.starts_with("ssh_imp_") {
            return Err(INVALID_REQUEST);
        }
        let raw_aliases = body
            .get("aliases")
            .and_then(Value::as_array)
            .ok_or(INVALID_REQUEST)?;
        if raw_aliases.is_empty() || raw_aliases.len() > MAX_MANAGED_SSH_SERVERS {
            return Err(INVALID_REQUEST);
        }
        let mut aliases: Vec<&str> = Vec::with_capacity(raw_aliases.len());
        for item in raw_aliases {
            let s = item.as_str().ok_or(INVALID_REQUEST)?;
            if !is_valid_ssh_alias(s) {
                return Err(INVALID_REQUEST);
            }
            aliases.push(s);
        }
        let tier = match body.get("tier") {
            None => "standard",
            Some(Value::String(s)) if matches!(s.as_str(), "standard" | "production") => s.as_str(),
            _ => return Err(INVALID_REQUEST),
        };
        let group = primary_group(body.get("group"))?;

        check_revision_bounds(revision)?;
        check_all_store_paths(profile)?;
        let mut doc = read_vault_document(profile)?;
        let (encrypted_secrets, plain_text_secrets) =
            check_secrets_metadata(&profile.join(SECRETS_FILE), runtime.cipher.can_encrypt())?;
        check_expected_revision(expected_rev, revision)?;

        let batch = self
            .import_batch
            .as_ref()
            .filter(|b| {
                b.source == ImportSource::Config
                    && b.token == token
                    && b.revision == revision
                    && runtime.now_ms.saturating_sub(b.created_at) <= MAX_IMPORT_CACHE_MS
            })
            .cloned()
            .ok_or(CONFLICT)?;

        let wanted: HashSet<&str> = aliases.iter().copied().collect();
        let selected: Vec<ImportCandidate> = batch
            .candidates
            .iter()
            .filter(|c| wanted.contains(c.alias.as_str()))
            .cloned()
            .collect();
        if selected.is_empty()
            || selected.len() != aliases.len()
            || selected.iter().any(|c| c.already_added)
        {
            return Err(INVALID_REQUEST);
        }

        let env = runtime.resolve_config_env().ok();
        let (imported_ids, skipped_count) = import_candidates_into_doc(
            &mut doc,
            &selected,
            ImportOptions {
                tier: Some(tier),
                sign_in: Some("ssh_config"),
                credential_id: None,
                group: group.as_deref().filter(|g| !g.is_empty()),
            },
            env.as_ref(),
            runtime.now_ms,
        )?;
        write_vault_document(profile, &doc)?;

        let next_rev = bump_revision(revision)?;
        self.import_batch = None;
        let mut snap = project_snapshot_from_doc(
            profile,
            &doc,
            login_details,
            runtime.now_ms,
            encrypted_secrets,
            plain_text_secrets,
            next_rev,
        )?;
        if let Some(obj) = snap.as_object_mut() {
            obj.insert("importedCount".to_owned(), Value::from(imported_ids.len()));
            obj.insert("skippedCount".to_owned(), Value::from(skipped_count));
            obj.insert(
                "importedIds".to_owned(),
                Value::Array(imported_ids.into_iter().map(Value::String).collect()),
            );
        }
        Ok((snap, next_rev))
    }

    fn handle_upsert_server(
        &mut self,
        profile: &Path,
        body: &Map<String, Value>,
        login_details: bool,
        revision: u64,
        runtime: &SshRuntime<'_>,
    ) -> Result<(Value, u64), &'static str> {
        check_keys(
            body,
            &[
                "action",
                "id",
                "alias",
                "name",
                "host",
                "port",
                "username",
                "tier",
                "group",
                "jumpServerId",
                "note",
                "signIn",
                "credentialId",
                "trustKey",
                "inlineLogin",
                "confirmed",
                "expectedRevision",
            ],
        )?;
        let expected_rev = optional_revision(body)?;
        let input_id = match body.get("id") {
            None => None,
            Some(v) => Some(require_trimmed_non_empty_safe_str(Some(v), MAX_ID_CHARS)?),
        };
        let input_alias = match body.get("alias") {
            None => None,
            Some(Value::String(s)) => {
                let trimmed = s.trim();
                if !is_valid_ssh_alias(trimmed) {
                    return Err(INVALID_REQUEST);
                }
                Some(trimmed.to_owned())
            }
            Some(_) => return Err(INVALID_REQUEST),
        };
        let input_name: Option<Option<String>> = match body.get("name") {
            None => None,
            Some(Value::Null) => Some(None),
            Some(Value::String(s)) if is_safe_string(s, 80) => {
                let norm = normalize_ssh_server_name(s);
                Some((!norm.is_empty()).then_some(norm))
            }
            Some(_) => return Err(INVALID_REQUEST),
        };
        let host = body
            .get("host")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|h| is_valid_ssh_host(h))
            .ok_or(INVALID_REQUEST)?
            .to_owned();
        let username = body
            .get("username")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|u| is_valid_ssh_username(u))
            .ok_or(INVALID_REQUEST)?
            .to_owned();
        let port = match body.get("port") {
            None => 22u16,
            Some(v) => {
                let p = json_i64_opt(Some(v)).ok_or(INVALID_REQUEST)?;
                if !is_valid_ssh_port(p) {
                    return Err(INVALID_REQUEST);
                }
                p as u16
            }
        };
        let tier = match body.get("tier").and_then(Value::as_str) {
            Some("standard") => "standard",
            Some("production") => "production",
            _ => return Err(INVALID_REQUEST),
        };
        let note = match body.get("note") {
            None => String::new(),
            Some(v) => require_safe_str(Some(v), MAX_NOTE_CHARS)?.trim().to_owned(),
        };
        let sign_in = match body.get("signIn").and_then(Value::as_str) {
            Some("ssh_config") => "ssh_config",
            Some("credential") => "credential",
            _ => return Err(INVALID_REQUEST),
        };
        let input_cred_id = match body.get("credentialId") {
            None | Some(Value::Null) => None,
            Some(v) => Some(require_trimmed_non_empty_safe_str(Some(v), MAX_ID_CHARS)?.to_owned()),
        };
        let input_jump_id: Option<Option<String>> = match body.get("jumpServerId") {
            None => None,
            Some(Value::Null) => Some(None),
            Some(v) => Some(Some(
                require_trimmed_non_empty_safe_str(Some(v), MAX_ID_CHARS)?.to_owned(),
            )),
        };
        let input_group = primary_group(body.get("group"))?;
        let trust_key = match body.get("trustKey") {
            None => None,
            Some(Value::Object(tk)) => {
                check_keys(tk, &["algorithm", "fingerprint"])?;
                let algo = tk
                    .get("algorithm")
                    .and_then(Value::as_str)
                    .ok_or(INVALID_REQUEST)?;
                let fp = tk
                    .get("fingerprint")
                    .and_then(Value::as_str)
                    .ok_or(INVALID_REQUEST)?;
                if !is_valid_host_key_digest(algo, fp) {
                    return Err(INVALID_REQUEST);
                }
                Some((algo.to_owned(), fp.to_owned()))
            }
            Some(_) => return Err(INVALID_REQUEST),
        };
        let inline_login = match body.get("inlineLogin") {
            None => None,
            Some(Value::Object(map)) => Some(map),
            Some(_) => return Err(INVALID_REQUEST),
        };

        check_revision_bounds(revision)?;
        check_all_store_paths(profile)?;
        let mut doc = read_vault_document(profile)?;
        let (encrypted_secrets, mut plain_text_secrets) =
            check_secrets_metadata(&profile.join(SECRETS_FILE), runtime.cipher.can_encrypt())?;
        check_expected_revision(expected_rev, revision)?;

        let existing_idx = match input_id {
            Some(id) => Some(find_active_server_index(&doc.servers, id).ok_or(NOT_FOUND)?),
            None => None,
        };
        let existing_snapshot = existing_idx.and_then(|i| doc.servers[i].as_object().cloned());
        let existing_ref = existing_snapshot.as_ref();

        if let Some(existing) = existing_ref
            && is_config_ssh_server(existing)
        {
            let ex_alias = existing.get("alias").and_then(Value::as_str);
            let ex_host = existing.get("host").and_then(Value::as_str);
            let ex_port = json_i64_opt(existing.get("port"));
            let ex_user = existing.get("username").and_then(Value::as_str);
            if input_alias.as_deref().is_some_and(|a| Some(a) != ex_alias)
                || ex_host != Some(host.as_str())
                || ex_port != Some(i64::from(port))
                || ex_user != Some(username.as_str())
            {
                return Err(OPERATION_RESTRICTED);
            }
        }

        let resolved_jump_id = match &input_jump_id {
            Some(None) => None,
            Some(Some(j)) => Some(j.as_str()),
            None => existing_ref
                .and_then(|e| e.get("jumpServerId"))
                .and_then(Value::as_str),
        };
        if let Some(jump_id) = resolved_jump_id {
            validate_jump_chain(&doc.servers, input_id, jump_id)?;
        }

        let existing_groups: Vec<String> = existing_ref
            .and_then(|e| e.get("groups"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let groups = match input_group {
            None => existing_groups,
            Some(ref g) if g.is_empty() => Vec::new(),
            Some(g) => {
                let mut combined = vec![g];
                if existing_groups.len() > 1 {
                    combined.extend(existing_groups[1..].iter().cloned());
                }
                normalize_ssh_groups(&combined)
            }
        };

        if existing_ref.is_none() && doc.active_server_count() >= MAX_MANAGED_SSH_SERVERS {
            return Err(OPERATION_RESTRICTED);
        }

        let existing_alias = existing_ref
            .and_then(|e| e.get("alias"))
            .and_then(Value::as_str);
        let effective_alias = input_alias
            .clone()
            .or_else(|| existing_alias.map(str::to_owned));

        let existing_name_norm = existing_ref
            .and_then(|e| e.get("name"))
            .and_then(Value::as_str)
            .map(normalize_ssh_server_name)
            .unwrap_or_default();
        let display_name = match &input_name {
            None => existing_name_norm.clone(),
            Some(None) => String::new(),
            Some(Some(n)) => n.clone(),
        };

        let is_existing_config = existing_ref.is_some_and(is_config_ssh_server);
        if !is_existing_config
            && find_duplicate_ssh_server(&doc.servers, &host, port, &username, input_id)
        {
            return Err(CONFLICT);
        }
        if display_name != existing_name_norm {
            let candidate_name = if !display_name.is_empty() {
                display_name.as_str()
            } else {
                effective_alias.as_deref().unwrap_or("")
            };
            if find_ssh_server_name_conflict(&doc.servers, candidate_name, input_id) {
                return Err(CONFLICT);
            }
        }
        if let Some(ref eff_alias) = effective_alias {
            let lower = eff_alias.to_lowercase();
            if active_servers(&doc.servers).any(|s| {
                s.get("id").and_then(Value::as_str) != input_id
                    && s.get("alias")
                        .and_then(Value::as_str)
                        .is_some_and(|a| a.to_lowercase() == lower)
            }) {
                return Err(CONFLICT);
            }
        }

        let final_alias = match effective_alias {
            Some(a) => a,
            None => {
                let mut taken: HashSet<String> = HashSet::new();
                for s in active_servers(&doc.servers) {
                    if let Some(a) = s.get("alias").and_then(Value::as_str) {
                        taken.insert(a.to_lowercase());
                    }
                    if let Some(n) = s.get("name").and_then(Value::as_str) {
                        taken.insert(n.to_lowercase());
                    }
                }
                generate_ssh_server_alias(&host, &taken, port)
            }
        };
        if !is_valid_ssh_alias(&final_alias) {
            return Err(INVALID_REQUEST);
        }
        if active_servers(&doc.servers).any(|s| {
            s.get("id").and_then(Value::as_str) != input_id
                && existing_alias != Some(final_alias.as_str())
                && s.get("name").and_then(Value::as_str).is_some_and(|n| {
                    normalize_ssh_server_name(n).to_lowercase() == final_alias.to_lowercase()
                })
        }) {
            return Err(CONFLICT);
        }

        // Reject unsupported trustKey on ssh_config servers lacking offeredKey.publicKeyBase64
        // before creating any inline credential or mutating anything.
        if trust_key.is_some() && sign_in == "ssh_config" && inline_login.is_none() {
            let has_pub = existing_ref
                .and_then(|e| e.get("lastCheck"))
                .and_then(Value::as_object)
                .and_then(|c| c.get("offeredKey"))
                .and_then(Value::as_object)
                .and_then(|o| o.get("publicKeyBase64"))
                .and_then(Value::as_str)
                .is_some();
            if !has_pub {
                return Err(REQUEST_FAILED);
            }
        }

        let mut resolved_sign_in = sign_in;
        let mut resolved_cred_id = if sign_in == "credential" {
            input_cred_id.clone()
        } else {
            None
        };
        let mut updated_cred_id: Option<String> = None;
        let mut secrets_store: Option<SshSecretsStore> = None;
        let mut secret_rollback: Option<SecretRollback> = None;
        let mut retired_secret_id: Option<String> = None;

        if let Some(inline_map) = inline_login {
            let target_id = inline_map.get("id").and_then(Value::as_str);
            let existing_cred =
                target_id.and_then(|id| find_active_credential(&doc.credentials, id));
            let mode_str = inline_map.get("mode").and_then(Value::as_str);
            if mode_str == Some("update") {
                let server_cred_id = existing_ref
                    .and_then(|e| e.get("credentialId"))
                    .and_then(Value::as_str);
                let cred_auth = existing_cred
                    .and_then(|c| c.get("authType"))
                    .and_then(Value::as_str);
                let inline_auth = inline_map.get("authType").and_then(Value::as_str);
                if existing_cred.is_none()
                    || server_cred_id != target_id
                    || inline_auth != cred_auth
                {
                    return Err(CONFLICT);
                }
            }
            if mode_str == Some("create") && doc.active_credential_count() >= MAX_SSH_CREDENTIALS {
                return Err(OPERATION_RESTRICTED);
            }

            let mut store = SshSecretsStore::load(profile, runtime.cipher)?;
            let saved_secret = existing_cred
                .and_then(|c| c.get("id"))
                .and_then(Value::as_str)
                .and_then(|id| store.get(id))
                .cloned();
            let (home, windows) = runtime.home_and_platform();
            let (mode, validated) = validate_inline_login(
                inline_map,
                existing_cred,
                saved_secret.as_ref(),
                runtime.cipher.can_encrypt(),
                home.as_deref(),
                windows,
            )?;

            let outcome = apply_validated_credential_to_doc(
                profile,
                &mut doc,
                &mut store,
                runtime.cipher,
                validated,
                runtime.now_ms,
            )?;
            plain_text_secrets = store.is_plain_text();
            resolved_sign_in = "credential";
            resolved_cred_id = Some(outcome.id.clone());
            if mode == "update" {
                updated_cred_id = Some(outcome.id);
            }
            secret_rollback = outcome.rollback;
            retired_secret_id = outcome.retired_id;
            secrets_store = Some(store);
        } else if resolved_sign_in == "credential"
            && let Some(ref cid) = resolved_cred_id
            && find_active_credential(&doc.credentials, cid).is_none()
        {
            return Err(NOT_FOUND);
        }

        let now = runtime.now_ms;
        let first_server = existing_ref.is_none() && doc.active_server_count() == 0;
        let target_id = match existing_ref
            .and_then(|e| e.get("id"))
            .and_then(Value::as_str)
        {
            Some(id) => id.to_owned(),
            None => generate_uuid_v4()?,
        };

        let endpoint_changed = existing_ref.is_some_and(|e| {
            e.get("host").and_then(Value::as_str) != Some(host.as_str())
                || json_i64_opt(e.get("port")) != Some(i64::from(port))
        });
        let auth_changed = existing_ref.is_some_and(|e| {
            server_sign_in_mode(e) != resolved_sign_in
                || e.get("credentialId").and_then(Value::as_str) != resolved_cred_id.as_deref()
        });

        let (_, windows) = runtime.home_and_platform();
        let preserved_config_file = existing_ref
            .and_then(|e| e.get("configFile"))
            .and_then(Value::as_str)
            .filter(|f| {
                is_local_absolute_config_path(f, windows) && !is_blocked_executable_path(f, windows)
            })
            .map(str::to_owned);

        let mut record = Map::new();
        record.insert("id".to_owned(), Value::String(target_id.clone()));
        record.insert("alias".to_owned(), Value::String(final_alias.clone()));
        if !display_name.is_empty() && display_name != final_alias {
            record.insert("name".to_owned(), Value::String(display_name));
        }
        record.insert("host".to_owned(), Value::String(host.clone()));
        record.insert("port".to_owned(), Value::from(port));
        record.insert("username".to_owned(), Value::String(username));
        record.insert(
            "groups".to_owned(),
            Value::Array(groups.into_iter().map(Value::String).collect()),
        );
        record.insert("tier".to_owned(), Value::String(tier.to_owned()));
        record.insert("note".to_owned(), Value::String(note));
        record.insert(
            "signIn".to_owned(),
            Value::String(resolved_sign_in.to_owned()),
        );
        record.insert(
            "source".to_owned(),
            Value::String(if is_existing_config {
                "ssh_config".to_owned()
            } else {
                "manual".to_owned()
            }),
        );
        if let Some(pj) = existing_ref
            .and_then(|e| e.get("proxyJump"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            record.insert("proxyJump".to_owned(), Value::String(pj.to_owned()));
        }
        if let Some(cf) = preserved_config_file {
            record.insert("configFile".to_owned(), Value::String(cf));
        }
        if let Some(jump_id) = resolved_jump_id {
            record.insert("jumpServerId".to_owned(), Value::String(jump_id.to_owned()));
        }
        if resolved_sign_in == "credential"
            && let Some(ref cid) = resolved_cred_id
        {
            record.insert("credentialId".to_owned(), Value::String(cid.clone()));
        } else if resolved_sign_in == "credential"
            && !auth_changed
            && let Some(issue) = existing_ref
                .and_then(|e| e.get("syncCredentialIssue"))
                .and_then(Value::as_str)
        {
            record.insert(
                "syncCredentialIssue".to_owned(),
                Value::String(issue.to_owned()),
            );
        }

        let mut host_key_value = if !endpoint_changed {
            existing_ref.and_then(|e| e.get("hostKey")).cloned()
        } else {
            None
        };
        let mut clear_check_for_trust = false;
        if let Some((tk_algo, tk_fp)) = trust_key {
            if resolved_sign_in == "ssh_config" {
                let offered = existing_ref
                    .and_then(|e| e.get("lastCheck"))
                    .and_then(Value::as_object)
                    .and_then(|c| c.get("offeredKey"))
                    .and_then(Value::as_object);
                let pub_b64 = offered
                    .and_then(|o| o.get("publicKeyBase64"))
                    .and_then(Value::as_str)
                    .ok_or(REQUEST_FAILED)?;
                let host_pattern = offered
                    .and_then(|o| o.get("hostPattern"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| format_known_hosts_host_pattern(&host, port));
                let kh_file = ssh_known_hosts_file(profile);
                let (saved_algo, saved_fp) =
                    upsert_kettu_known_host(&kh_file, &host_pattern, &tk_algo, pub_b64, false)?;
                host_key_value = Some(json!({
                    "algorithm": saved_algo,
                    "fingerprint": saved_fp,
                    "verifiedAt": now,
                    "trustSource": "kettu_known_hosts",
                    "trustedFile": kh_file.to_string_lossy(),
                }));
            } else {
                host_key_value = Some(json!({
                    "algorithm": tk_algo,
                    "fingerprint": tk_fp,
                    "verifiedAt": now,
                    "trustSource": "vault",
                }));
            }
            clear_check_for_trust = true;
        }
        if let Some(hk) = host_key_value {
            record.insert("hostKey".to_owned(), hk);
        }
        if !endpoint_changed {
            if let Some(os) = existing_ref.and_then(|e| e.get("remoteOs")).cloned() {
                record.insert("remoteOs".to_owned(), os);
            }
            if let Some(label) = existing_ref.and_then(|e| e.get("remoteOsLabel")).cloned() {
                record.insert("remoteOsLabel".to_owned(), label);
            }
        }
        if !endpoint_changed
            && !auth_changed
            && let Some(check) = existing_ref.and_then(|e| e.get("lastCheck")).cloned()
        {
            let status = check.get("status").and_then(Value::as_str);
            if !(clear_check_for_trust
                && matches!(status, Some("new_host_key" | "host_key_changed")))
            {
                record.insert("lastCheck".to_owned(), check);
            }
        }
        record.insert("updatedAt".to_owned(), Value::from(now));

        if let Some(idx) = existing_idx {
            doc.servers[idx] = Value::Object(record);
        } else {
            doc.servers.push(Value::Object(record));
        }
        if first_server {
            doc.enabled = true;
        }

        if let Err(err) = write_vault_document(profile, &doc) {
            if let (Some(mut store), Some(rb)) = (secrets_store, secret_rollback) {
                rb.restore(profile, &mut store, runtime.cipher);
            }
            return Err(err);
        }
        if let (Some(mut store), Some(retired)) = (secrets_store, retired_secret_id)
            && runtime.cipher.can_encrypt()
        {
            let _ = store.delete(profile, runtime.cipher, &retired);
        }

        let mut affected = vec![target_id.clone()];
        if let Some(ref updated_cid) = updated_cred_id {
            for srv in active_servers(&doc.servers) {
                if srv.get("credentialId").and_then(Value::as_str) == Some(updated_cid.as_str())
                    && let Some(sid) = srv.get("id").and_then(Value::as_str)
                    && sid != target_id
                {
                    affected.push(sid.to_owned());
                }
            }
        }

        let next_rev = bump_revision(revision)?;
        self.import_batch = None;
        let mut snap = project_snapshot_from_doc(
            profile,
            &doc,
            login_details,
            now,
            encrypted_secrets,
            plain_text_secrets,
            next_rev,
        )?;
        if let Some(obj) = snap.as_object_mut() {
            obj.insert("serverId".to_owned(), Value::String(target_id));
            if let Some(cid) = resolved_cred_id {
                obj.insert("credentialId".to_owned(), Value::String(cid));
            }
            obj.insert(
                "affectedServerIds".to_owned(),
                Value::Array(affected.into_iter().map(Value::String).collect()),
            );
        }
        Ok((snap, next_rev))
    }

    fn handle_bulk_update_servers(
        &mut self,
        profile: &Path,
        body: &Map<String, Value>,
        login_details: bool,
        revision: u64,
        runtime: &SshRuntime<'_>,
    ) -> Result<(Value, u64), &'static str> {
        check_keys(
            body,
            &["action", "ids", "patch", "confirmed", "expectedRevision"],
        )?;
        let expected_rev = optional_revision(body)?;
        let ids = parse_id_list(body.get("ids"), MAX_MANAGED_SSH_SERVERS)?;
        let patch = body
            .get("patch")
            .and_then(Value::as_object)
            .ok_or(INVALID_REQUEST)?;
        check_keys(
            patch,
            &[
                "addGroup",
                "replaceGroups",
                "tier",
                "signIn",
                "credentialId",
            ],
        )?;

        let add_group = if patch.contains_key("addGroup") {
            let g = primary_group(patch.get("addGroup"))?.ok_or(INVALID_REQUEST)?;
            if g.is_empty() {
                return Err(INVALID_REQUEST);
            }
            Some(g)
        } else {
            None
        };
        let replace_groups = match patch.get("replaceGroups") {
            None => None,
            Some(Value::Array(arr)) if arr.len() <= 8 => {
                let mut raw = Vec::with_capacity(arr.len());
                for item in arr {
                    let s = item.as_str().ok_or(INVALID_REQUEST)?;
                    if !is_safe_string(s, 48) {
                        return Err(INVALID_REQUEST);
                    }
                    raw.push(s.to_owned());
                }
                Some(normalize_ssh_groups(&raw))
            }
            Some(_) => return Err(INVALID_REQUEST),
        };
        let tier = match patch.get("tier") {
            None => None,
            Some(Value::String(s)) if matches!(s.as_str(), "standard" | "production") => {
                Some(s.as_str())
            }
            Some(_) => return Err(INVALID_REQUEST),
        };
        let sign_in = match patch.get("signIn") {
            None => None,
            Some(Value::String(s)) if matches!(s.as_str(), "ssh_config" | "credential") => {
                Some(s.as_str())
            }
            Some(_) => return Err(INVALID_REQUEST),
        };
        let credential_id: Option<Option<String>> = match patch.get("credentialId") {
            None => None,
            Some(Value::Null) => Some(None),
            Some(v) => Some(Some(
                require_trimmed_non_empty_safe_str(Some(v), MAX_ID_CHARS)?.to_owned(),
            )),
        };

        check_revision_bounds(revision)?;
        check_all_store_paths(profile)?;
        let mut doc = read_vault_document(profile)?;
        let (encrypted_secrets, plain_text_secrets) =
            check_secrets_metadata(&profile.join(SECRETS_FILE), runtime.cipher.can_encrypt())?;
        check_expected_revision(expected_rev, revision)?;

        let known: HashSet<String> = active_servers(&doc.servers)
            .filter_map(|s| s.get("id").and_then(Value::as_str).map(str::to_owned))
            .collect();
        if ids.iter().any(|id| !known.contains(id.as_str())) {
            return Err(NOT_FOUND);
        }
        if let Some(Some(ref cid)) = credential_id
            && find_active_credential(&doc.credentials, cid).is_none()
        {
            return Err(NOT_FOUND);
        }

        let target_set: HashSet<&str> = ids.iter().map(String::as_str).collect();
        let now = runtime.now_ms;
        let mut any_modified = false;

        for entry in &mut doc.servers {
            let Some(server) = entry.as_object_mut() else {
                continue;
            };
            if is_deleted(server)
                || !server
                    .get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| target_set.contains(id))
            {
                continue;
            }
            let mut modified = false;
            if let Some(ref next_groups) = replace_groups {
                server.insert(
                    "groups".to_owned(),
                    Value::Array(next_groups.iter().cloned().map(Value::String).collect()),
                );
                modified = true;
            } else if let Some(ref added) = add_group {
                let mut current: Vec<String> = server
                    .get("groups")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                current.push(added.clone());
                let normalized = normalize_ssh_groups(&current);
                server.insert(
                    "groups".to_owned(),
                    Value::Array(normalized.into_iter().map(Value::String).collect()),
                );
                modified = true;
            }
            if let Some(t) = tier {
                server.insert("tier".to_owned(), Value::String(t.to_owned()));
                modified = true;
            }
            if sign_in == Some("ssh_config") {
                server.insert("signIn".to_owned(), Value::String("ssh_config".to_owned()));
                server.remove("credentialId");
                server.remove("syncCredentialIssue");
                server.remove("lastCheck");
                modified = true;
            } else if let Some(ref cid_patch) = credential_id {
                match cid_patch {
                    None => {
                        server.remove("credentialId");
                    }
                    Some(cid) => {
                        server.insert("signIn".to_owned(), Value::String("credential".to_owned()));
                        server.insert("credentialId".to_owned(), Value::String(cid.clone()));
                    }
                }
                server.remove("syncCredentialIssue");
                server.remove("lastCheck");
                modified = true;
            } else if sign_in == Some("credential") {
                server.insert("signIn".to_owned(), Value::String("credential".to_owned()));
                server.remove("syncCredentialIssue");
                server.remove("lastCheck");
                modified = true;
            }
            if modified {
                server.insert("updatedAt".to_owned(), Value::from(now));
                any_modified = true;
            }
        }

        if any_modified {
            write_vault_document(profile, &doc)?;
        }
        let next_rev = bump_revision(revision)?;
        self.import_batch = None;
        let snap = project_snapshot_from_doc(
            profile,
            &doc,
            login_details,
            now,
            encrypted_secrets,
            plain_text_secrets,
            next_rev,
        )?;
        Ok((snap, next_rev))
    }

    fn handle_delete_server(
        &mut self,
        profile: &Path,
        body: &Map<String, Value>,
        login_details: bool,
        revision: u64,
        runtime: &SshRuntime<'_>,
    ) -> Result<(Value, u64), &'static str> {
        check_keys(
            body,
            &["action", "serverId", "confirmed", "expectedRevision"],
        )?;
        let expected_rev = optional_revision(body)?;
        let server_id =
            require_trimmed_non_empty_safe_str(body.get("serverId"), MAX_ID_CHARS)?.to_owned();
        self.delete_servers_inner(
            profile,
            &[server_id],
            expected_rev,
            login_details,
            revision,
            runtime,
        )
    }

    fn handle_delete_servers(
        &mut self,
        profile: &Path,
        body: &Map<String, Value>,
        login_details: bool,
        revision: u64,
        runtime: &SshRuntime<'_>,
    ) -> Result<(Value, u64), &'static str> {
        check_keys(
            body,
            &["action", "serverIds", "confirmed", "expectedRevision"],
        )?;
        let expected_rev = optional_revision(body)?;
        let ids = parse_id_list(body.get("serverIds"), MAX_MANAGED_SSH_SERVERS)?;
        self.delete_servers_inner(
            profile,
            &ids,
            expected_rev,
            login_details,
            revision,
            runtime,
        )
    }

    fn delete_servers_inner(
        &mut self,
        profile: &Path,
        server_ids: &[String],
        expected_rev: Option<u64>,
        login_details: bool,
        revision: u64,
        runtime: &SshRuntime<'_>,
    ) -> Result<(Value, u64), &'static str> {
        check_revision_bounds(revision)?;
        check_all_store_paths(profile)?;
        let mut doc = read_vault_document(profile)?;
        let (encrypted_secrets, mut plain_text_secrets) =
            check_secrets_metadata(&profile.join(SECRETS_FILE), runtime.cipher.can_encrypt())?;
        check_expected_revision(expected_rev, revision)?;

        let known: HashSet<String> = active_servers(&doc.servers)
            .filter_map(|s| s.get("id").and_then(Value::as_str).map(str::to_owned))
            .collect();
        if server_ids.iter().any(|id| !known.contains(id.as_str())) {
            return Err(NOT_FOUND);
        }

        let target_set: HashSet<&str> = server_ids.iter().map(String::as_str).collect();
        let mut still_used: HashSet<String> = HashSet::new();
        let mut candidate_orphans: HashSet<String> = HashSet::new();
        for s in active_servers(&doc.servers) {
            let Some(id) = s.get("id").and_then(Value::as_str) else {
                continue;
            };
            let Some(cid) = s.get("credentialId").and_then(Value::as_str) else {
                continue;
            };
            if target_set.contains(id) {
                candidate_orphans.insert(cid.to_owned());
            } else {
                still_used.insert(cid.to_owned());
            }
        }
        let orphaned: HashSet<String> = candidate_orphans
            .into_iter()
            .filter(|cid| !still_used.contains(cid))
            .collect();

        // Pre-load secrets store BEFORE mutating `ssh-servers.json` if any orphaned credential
        // needs its secret deleted, so corrupt/undecryptable secrets fail closed before mutation.
        let can_encrypt = runtime.cipher.can_encrypt();
        let need_secrets_delete = can_encrypt
            && doc
                .credentials
                .iter()
                .filter_map(Value::as_object)
                .any(|c| {
                    !is_deleted(c)
                        && c.get("id")
                            .and_then(Value::as_str)
                            .is_some_and(|id| orphaned.contains(id))
                        && credential_may_store_secret(c)
                });
        let mut secrets_store = if need_secrets_delete {
            Some(SshSecretsStore::load(profile, runtime.cipher)?)
        } else {
            None
        };

        let now = runtime.now_ms;
        let mut deleted_any = false;
        for entry in &mut doc.servers {
            let Some(server) = entry.as_object_mut() else {
                continue;
            };
            if is_deleted(server) {
                continue;
            }
            if server
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| target_set.contains(id))
            {
                server.insert("deletedAt".to_owned(), Value::from(now));
                server.insert("updatedAt".to_owned(), Value::from(now));
                deleted_any = true;
            }
        }
        for entry in &mut doc.servers {
            let Some(server) = entry.as_object_mut() else {
                continue;
            };
            if is_deleted(server) {
                continue;
            }
            if server
                .get("jumpServerId")
                .and_then(Value::as_str)
                .is_some_and(|jid| target_set.contains(jid))
            {
                server.remove("jumpServerId");
                server.insert("updatedAt".to_owned(), Value::from(now));
                deleted_any = true;
            }
        }

        let mut deleted_cred_ids = Vec::new();
        for entry in &mut doc.credentials {
            let Some(cred) = entry.as_object_mut() else {
                continue;
            };
            if is_deleted(cred) {
                continue;
            }
            let Some(cid) = cred.get("id").and_then(Value::as_str).map(str::to_owned) else {
                continue;
            };
            if !orphaned.contains(&cid) {
                continue;
            }
            // Mirrors SshVault.deleteServers: read-only secrets store cannot lose the secret,
            // so keep the credential metadata rather than orphan the secret entry.
            if !can_encrypt && credential_may_store_secret(cred) {
                continue;
            }
            cred.insert("deletedAt".to_owned(), Value::from(now));
            cred.insert("updatedAt".to_owned(), Value::from(now));
            deleted_cred_ids.push(cid);
        }

        if deleted_any {
            write_vault_document(profile, &doc)?;
            if let Some(ref mut store) = secrets_store
                && !deleted_cred_ids.is_empty()
            {
                store.delete_many(profile, runtime.cipher, &deleted_cred_ids)?;
                plain_text_secrets = store.is_plain_text();
            }
        }

        let next_rev = bump_revision(revision)?;
        self.import_batch = None;
        let snap = project_snapshot_from_doc(
            profile,
            &doc,
            login_details,
            now,
            encrypted_secrets,
            plain_text_secrets,
            next_rev,
        )?;
        Ok((snap, next_rev))
    }

    fn handle_inspect_key_file(
        &mut self,
        profile: &Path,
        body: &Map<String, Value>,
        revision: u64,
        runtime: &SshRuntime<'_>,
    ) -> Result<(Value, u64), &'static str> {
        check_keys(
            body,
            &["action", "keyFilePath", "confirmed", "expectedRevision"],
        )?;
        let expected_rev = optional_revision(body)?;
        check_revision_bounds(revision)?;
        check_all_store_paths(profile)?;
        let _ = read_vault_document(profile)?;
        let _ = check_secrets_metadata(&profile.join(SECRETS_FILE), runtime.cipher.can_encrypt())?;
        check_expected_revision(expected_rev, revision)?;

        let raw_path = body
            .get("keyFilePath")
            .and_then(Value::as_str)
            .ok_or(INVALID_REQUEST)?;
        let (home, windows) = runtime.home_and_platform();
        let inspection = inspect_selected_key_file(raw_path, home.as_deref(), windows)?;
        Ok((inspection_to_wire(&inspection), revision))
    }

    fn handle_upsert_credential(
        &mut self,
        profile: &Path,
        body: &Map<String, Value>,
        login_details: bool,
        revision: u64,
        runtime: &SshRuntime<'_>,
    ) -> Result<(Value, u64), &'static str> {
        let expected_rev = optional_revision(body)?;
        let input_id = match body.get("id") {
            None => None,
            Some(v) => Some(require_trimmed_non_empty_safe_str(Some(v), MAX_ID_CHARS)?),
        };

        check_revision_bounds(revision)?;
        check_all_store_paths(profile)?;
        let mut doc = read_vault_document(profile)?;
        let _ = check_secrets_metadata(&profile.join(SECRETS_FILE), runtime.cipher.can_encrypt())?;
        check_expected_revision(expected_rev, revision)?;

        let existing = match input_id {
            Some(id) => Some(find_active_credential(&doc.credentials, id).ok_or(NOT_FOUND)?),
            None => None,
        };
        if existing.is_none() && doc.active_credential_count() >= MAX_SSH_CREDENTIALS {
            return Err(OPERATION_RESTRICTED);
        }

        let mut store = SshSecretsStore::load(profile, runtime.cipher)?;
        let saved_secret = existing
            .and_then(|c| c.get("id"))
            .and_then(Value::as_str)
            .and_then(|id| store.get(id))
            .cloned();
        let (home, windows) = runtime.home_and_platform();
        let validated = validate_credential_input(
            body,
            existing,
            saved_secret.as_ref(),
            runtime.cipher.can_encrypt(),
            home.as_deref(),
            windows,
        )?;

        let outcome = apply_validated_credential_to_doc(
            profile,
            &mut doc,
            &mut store,
            runtime.cipher,
            validated,
            runtime.now_ms,
        )?;
        if let Err(err) = write_vault_document(profile, &doc) {
            if let Some(rb) = outcome.rollback {
                rb.restore(profile, &mut store, runtime.cipher);
            }
            return Err(err);
        }
        if let Some(retired) = outcome.retired_id
            && runtime.cipher.can_encrypt()
        {
            let _ = store.delete(profile, runtime.cipher, &retired);
        }

        let next_rev = bump_revision(revision)?;
        self.import_batch = None;
        let mut snap = project_snapshot_from_doc(
            profile,
            &doc,
            login_details,
            runtime.now_ms,
            store.can_encrypt(),
            store.is_plain_text(),
            next_rev,
        )?;
        if let Some(obj) = snap.as_object_mut() {
            obj.insert("credentialId".to_owned(), Value::String(outcome.id));
        }
        Ok((snap, next_rev))
    }

    fn handle_delete_credential(
        &mut self,
        profile: &Path,
        body: &Map<String, Value>,
        login_details: bool,
        revision: u64,
        runtime: &SshRuntime<'_>,
    ) -> Result<(Value, u64), &'static str> {
        check_keys(
            body,
            &["action", "credentialId", "confirmed", "expectedRevision"],
        )?;
        let expected_rev = optional_revision(body)?;
        let cred_id = require_trimmed_non_empty_safe_str(body.get("credentialId"), MAX_ID_CHARS)?;

        check_revision_bounds(revision)?;
        check_all_store_paths(profile)?;
        let mut doc = read_vault_document(profile)?;
        let (encrypted_secrets, mut plain_text_secrets) =
            check_secrets_metadata(&profile.join(SECRETS_FILE), runtime.cipher.can_encrypt())?;
        check_expected_revision(expected_rev, revision)?;

        let cred_idx = find_active_credential_index(&doc.credentials, cred_id).ok_or(NOT_FOUND)?;
        let cred_obj = doc.credentials[cred_idx].as_object().ok_or(NOT_FOUND)?;

        let in_use = active_servers(&doc.servers).any(|s| {
            s.get("credentialId").and_then(Value::as_str) == Some(cred_id)
                && server_sign_in_mode(s) != "ssh_config"
        });
        if in_use {
            return Err(REQUEST_FAILED);
        }

        let may_have_secret = credential_may_store_secret(cred_obj);
        if may_have_secret && !runtime.cipher.can_encrypt() {
            return Err(OPERATION_RESTRICTED);
        }
        let mut store = if runtime.cipher.can_encrypt() && may_have_secret {
            Some(SshSecretsStore::load(profile, runtime.cipher)?)
        } else {
            None
        };

        let now = runtime.now_ms;
        if let Some(cred_mut) = doc.credentials[cred_idx].as_object_mut() {
            cred_mut.insert("deletedAt".to_owned(), Value::from(now));
            cred_mut.insert("updatedAt".to_owned(), Value::from(now));
        }
        for entry in &mut doc.servers {
            if let Some(srv) = entry.as_object_mut()
                && !is_deleted(srv)
                && srv.get("credentialId").and_then(Value::as_str) == Some(cred_id)
            {
                srv.remove("credentialId");
                srv.insert("updatedAt".to_owned(), Value::from(now));
            }
        }

        write_vault_document(profile, &doc)?;
        if let Some(ref mut s) = store {
            s.delete(profile, runtime.cipher, cred_id)?;
            plain_text_secrets = s.is_plain_text();
        }

        let next_rev = bump_revision(revision)?;
        self.import_batch = None;
        let snap = project_snapshot_from_doc(
            profile,
            &doc,
            login_details,
            now,
            encrypted_secrets,
            plain_text_secrets,
            next_rev,
        )?;
        Ok((snap, next_rev))
    }

    fn handle_list_key_files(
        &mut self,
        body: &Map<String, Value>,
        revision: u64,
        runtime: &SshRuntime<'_>,
    ) -> Result<(Value, u64), &'static str> {
        check_keys(body, &["action"])?;
        let (home, windows) = runtime.home_and_platform();
        let files = list_local_ssh_key_files(home.as_deref(), windows);
        Ok((json!({ "files": files }), revision))
    }

    fn handle_probe_servers(
        &mut self,
        profile: &Path,
        body: &Map<String, Value>,
        login_details: bool,
        revision: u64,
        runtime: &SshRuntime<'_>,
    ) -> Result<(Value, u64), &'static str> {
        check_keys(body, &["action", "serverIds", "signIn"])?;
        let ids = parse_id_list(body.get("serverIds"), MAX_MANAGED_SSH_SERVERS)?;
        let sign_in = match body.get("signIn") {
            None => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => return Err(INVALID_REQUEST),
        };
        // Interactive keyboard-interactive/password sign-in requires a live probe worker dialogue.
        if sign_in && self.dialogue.is_none() {
            return Err(OPERATION_RESTRICTED);
        }

        check_revision_bounds(revision)?;
        check_all_store_paths(profile)?;
        let mut doc = read_vault_document(profile)?;
        let (encrypted_secrets, plain_text_secrets) =
            check_secrets_metadata(&profile.join(SECRETS_FILE), runtime.cipher.can_encrypt())?;

        // Preflight the whole batch before allowing any outbound connection.
        let mut targets = Vec::new();
        let (home, windows) = runtime.home_and_platform();
        for id in &ids {
            if let Some(srv) = find_active_server(&doc.servers, id) {
                let login = if server_sign_in_mode(srv) == "ssh_config" {
                    (None, None)
                } else if self.dialogue.is_some() {
                    (
                        None,
                        Some(super::probe::managed::Chain::saved(
                            profile,
                            &doc,
                            srv,
                            runtime.cipher,
                            sign_in,
                        )?),
                    )
                } else {
                    (
                        Some(super::probe::credential::Login::resolve(
                            profile,
                            &doc,
                            srv,
                            home.as_deref(),
                            windows,
                        )?),
                        None,
                    )
                };
                targets.push((srv, login));
            }
        }

        let mut results = Vec::with_capacity(targets.len());
        if !targets.is_empty() {
            for (server, login) in targets {
                let res = match login {
                    (_, Some(chain)) => chain.probe(
                        profile,
                        &doc,
                        self.dialogue.as_deref().ok_or(OPERATION_RESTRICTED)?,
                        sign_in,
                    )?,
                    (Some(login), _) => login.probe(profile, server, runtime.runner)?,
                    _ => probe_ssh_config_server(
                        profile,
                        server,
                        &runtime.resolve_config_env()?,
                        runtime.runner,
                    )?,
                };
                results.push(res);
            }
            // A later probe can outlive an edit to an earlier target or its
            // credential. Do not restore that stale snapshot on writeback.
            let live = read_vault_document(profile).map_err(|_| CONFLICT)?;
            if live.enabled != doc.enabled
                || live.config_sign_in_migrated != doc.config_sign_in_migrated
                || live.servers != doc.servers
                || live.credentials != doc.credentials
            {
                return Err(CONFLICT);
            }
        }

        let mut next_rev = revision;
        if !results.is_empty()
            && apply_probe_results_to_servers(&mut doc.servers, &results, runtime.now_ms)
        {
            write_vault_document(profile, &doc)?;
            next_rev = bump_revision(revision)?;
            self.import_batch = None;
        }

        let mut snap = project_snapshot_from_doc(
            profile,
            &doc,
            login_details,
            runtime.now_ms,
            encrypted_secrets,
            plain_text_secrets,
            next_rev,
        )?;
        let projected: Vec<Value> = results.iter().map(project_test_result).collect();
        if let Some(obj) = snap.as_object_mut() {
            obj.insert("results".to_owned(), Value::Array(projected));
        }
        Ok((snap, next_rev))
    }
}

struct SecretRollback {
    id: String,
    previous: Option<SshCredentialSecret>,
}

impl SecretRollback {
    fn restore(self, profile: &Path, store: &mut SshSecretsStore, cipher: &dyn SecretCipher) {
        match self.previous {
            Some(prev) => {
                let _ = store.set(profile, cipher, &self.id, prev);
            }
            None => {
                let _ = store.delete(profile, cipher, &self.id);
            }
        }
    }
}

struct CredentialApplyOutcome {
    id: String,
    rollback: Option<SecretRollback>,
    retired_id: Option<String>,
}

fn apply_validated_credential_to_doc(
    profile: &Path,
    doc: &mut VaultDocument,
    store: &mut SshSecretsStore,
    cipher: &dyn SecretCipher,
    mut validated: ValidatedCredentialUpsert,
    now: i64,
) -> Result<CredentialApplyOutcome, &'static str> {
    let existing_idx = validated
        .id
        .as_deref()
        .and_then(|id| find_active_credential_index(&doc.credentials, id));
    let existing = existing_idx.and_then(|i| doc.credentials[i].as_object().cloned());
    let existing_ref = existing.as_ref();

    let auth_type_changed = existing_ref.is_some_and(|e| {
        e.get("authType").and_then(Value::as_str) != Some(validated.auth_type.as_str())
    });
    let existing_id = existing_ref
        .and_then(|e| e.get("id"))
        .and_then(Value::as_str);
    let existing_used_by_server = auth_type_changed
        && existing_id.is_some_and(|eid| {
            active_servers(&doc.servers).any(|s| {
                s.get("credentialId").and_then(Value::as_str) == Some(eid)
                    && server_sign_in_mode(s) != "ssh_config"
            })
        });
    if auth_type_changed
        && existing_ref.is_some_and(credential_may_store_secret)
        && !cipher.can_encrypt()
    {
        return Err(OPERATION_RESTRICTED);
    }
    let retire_existing = auth_type_changed && !existing_used_by_server;

    if (existing_ref.is_none() || (auth_type_changed && !retire_existing))
        && doc.active_credential_count() >= MAX_SSH_CREDENTIALS
    {
        return Err(OPERATION_RESTRICTED);
    }

    let target_id = if auth_type_changed {
        generate_uuid_v4()?
    } else {
        match existing_id {
            Some(id) => id.to_owned(),
            None => generate_uuid_v4()?,
        }
    };

    let prev_secret = store.get(&target_id).cloned();
    let mut secret_mutated = false;

    let mut key_algorithm = if auth_type_changed {
        None
    } else {
        existing_ref
            .and_then(|e| e.get("keyAlgorithm"))
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let mut key_fingerprint = if auth_type_changed {
        None
    } else {
        existing_ref
            .and_then(|e| e.get("keyFingerprint"))
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let mut has_passphrase = if auth_type_changed {
        None
    } else {
        existing_ref
            .and_then(|e| e.get("hasPassphrase"))
            .and_then(Value::as_bool)
    };
    let mut key_file_path: Option<String> = None;
    let mut agent_provider: Option<String> = None;
    let mut agent_socket_path: Option<String> = None;
    let mut agent_public_key: Option<String> = None;

    match validated.auth_type.as_str() {
        "managed_key" => {
            if let Some(key_pem) = validated.private_key.take() {
                let pass = validated.passphrase.take();
                key_algorithm = validated.key_algorithm.take();
                key_fingerprint = validated.key_fingerprint.take();
                has_passphrase = Some(pass.is_some());
                store.set(
                    profile,
                    cipher,
                    &target_id,
                    SshCredentialSecret {
                        private_key: Some(key_pem),
                        passphrase: pass,
                        password: None,
                    },
                )?;
                secret_mutated = true;
            } else if auth_type_changed || !store.has(&target_id) {
                if !auth_type_changed && !cipher.can_encrypt() {
                    return Err(OPERATION_RESTRICTED);
                }
                return Err(INVALID_REQUEST);
            }
        }
        "managed_password" => {
            if let Some(pw) = validated.password.take() {
                store.set(
                    profile,
                    cipher,
                    &target_id,
                    SshCredentialSecret {
                        private_key: None,
                        passphrase: None,
                        password: Some(pw),
                    },
                )?;
                secret_mutated = true;
            } else if auth_type_changed || !store.has(&target_id) {
                if !auth_type_changed && !cipher.can_encrypt() {
                    return Err(OPERATION_RESTRICTED);
                }
                return Err(INVALID_REQUEST);
            }
            key_algorithm = None;
            key_fingerprint = None;
            has_passphrase = None;
        }
        "key_file" => {
            let path = validated.key_file_path.take().ok_or(INVALID_REQUEST)?;
            let editing_existing = !auth_type_changed
                && existing_ref
                    .and_then(|e| e.get("authType"))
                    .and_then(Value::as_str)
                    == Some("key_file");
            key_file_path = Some(path);
            key_algorithm = validated.key_algorithm.take();
            key_fingerprint = validated.key_fingerprint.take();

            if let Some(pass) = validated.passphrase.take() {
                store.set(
                    profile,
                    cipher,
                    &target_id,
                    SshCredentialSecret {
                        private_key: None,
                        passphrase: Some(pass),
                        password: None,
                    },
                )?;
                secret_mutated = true;
                has_passphrase = Some(true);
            } else if validated.clear_passphrase || !editing_existing {
                if !auth_type_changed
                    && (cipher.can_encrypt()
                        || existing_ref.is_some_and(credential_may_store_secret))
                    && store.has(&target_id)
                {
                    store.delete(profile, cipher, &target_id)?;
                    secret_mutated = true;
                }
                has_passphrase = Some(false);
            } else {
                has_passphrase = Some(if cipher.can_encrypt() {
                    store
                        .get(&target_id)
                        .and_then(|s| s.passphrase.as_deref())
                        .is_some()
                } else {
                    existing_ref
                        .and_then(|e| e.get("hasPassphrase"))
                        .and_then(Value::as_bool)
                        == Some(true)
                });
            }
        }
        "ssh_agent" => {
            agent_provider = validated.agent_provider.take();
            agent_socket_path = validated.agent_socket_path.take();
            agent_public_key = validated.agent_public_key.take();
            key_algorithm = validated.key_algorithm.take();
            key_fingerprint = validated.key_fingerprint.take();
            has_passphrase = None;
            if !auth_type_changed
                && (cipher.can_encrypt() || existing_ref.is_some_and(credential_may_store_secret))
                && store.has(&target_id)
            {
                store.delete(profile, cipher, &target_id)?;
                secret_mutated = true;
            }
        }
        _ => return Err(INVALID_REQUEST),
    }

    let mut meta = Map::new();
    meta.insert("id".to_owned(), Value::String(target_id.clone()));
    meta.insert("name".to_owned(), Value::String(validated.name.clone()));
    meta.insert(
        "authType".to_owned(),
        Value::String(validated.auth_type.clone()),
    );
    if let Some(algo) = key_algorithm {
        meta.insert("keyAlgorithm".to_owned(), Value::String(algo));
    }
    if let Some(fp) = key_fingerprint {
        meta.insert("keyFingerprint".to_owned(), Value::String(fp));
    }
    if let Some(hp) = has_passphrase {
        meta.insert("hasPassphrase".to_owned(), Value::Bool(hp));
    }
    if let Some(path) = key_file_path {
        meta.insert("keyFilePath".to_owned(), Value::String(path));
    }
    if let Some(provider) = agent_provider {
        meta.insert("agentProvider".to_owned(), Value::String(provider));
    }
    if let Some(sock) = agent_socket_path {
        meta.insert("agentSocketPath".to_owned(), Value::String(sock));
    }
    if let Some(pk) = agent_public_key {
        meta.insert("agentPublicKey".to_owned(), Value::String(pk));
    }
    meta.insert("updatedAt".to_owned(), Value::from(now));

    let mut retired_id = None;
    if !auth_type_changed && let Some(idx) = existing_idx {
        doc.credentials[idx] = Value::Object(meta);
    } else {
        doc.credentials.push(Value::Object(meta));
        if retire_existing
            && let Some(idx) = existing_idx
            && let Some(old_mut) = doc.credentials[idx].as_object_mut()
        {
            retired_id = old_mut.get("id").and_then(Value::as_str).map(str::to_owned);
            old_mut.insert("deletedAt".to_owned(), Value::from(now));
            old_mut.insert("updatedAt".to_owned(), Value::from(now));
        }
    }

    Ok(CredentialApplyOutcome {
        id: target_id.clone(),
        rollback: secret_mutated.then_some(SecretRollback {
            id: target_id,
            previous: prev_secret,
        }),
        retired_id,
    })
}

struct ImportOptions<'a> {
    tier: Option<&'a str>,
    sign_in: Option<&'a str>,
    credential_id: Option<&'a str>,
    group: Option<&'a str>,
}

fn import_candidates_into_doc(
    doc: &mut VaultDocument,
    candidates: &[ImportCandidate],
    options: ImportOptions<'_>,
    config_env: Option<&SshConfigEnv>,
    now: i64,
) -> Result<(Vec<String>, usize), &'static str> {
    let first_server = doc.active_server_count() == 0;
    let mut existing_aliases: HashSet<String> = active_servers(&doc.servers)
        .filter_map(|s| s.get("alias").and_then(Value::as_str))
        .map(str::to_lowercase)
        .collect();

    let needs_config_check = candidates.iter().any(|c| {
        c.from_config
            && c.config_file
                .as_deref()
                .is_some_and(|f| !f.trim().is_empty())
    });
    let trusted_configs = if needs_config_check {
        config_env.map(discover_trusted_ssh_config_set)
    } else {
        None
    };

    let mut imported_ids = Vec::new();
    let mut skipped_count = 0usize;
    let mut pending_jumps: Vec<(usize, String)> = Vec::new();

    for c in candidates {
        if doc.active_server_count() >= MAX_MANAGED_SSH_SERVERS {
            skipped_count += 1;
            continue;
        }
        let lower = c.alias.to_lowercase();
        if existing_aliases.contains(&lower)
            || !is_valid_ssh_alias(&c.alias)
            || !is_valid_ssh_host(&c.host)
            || !is_valid_ssh_username(&c.username)
            || !is_valid_ssh_port(i64::from(c.port))
        {
            skipped_count += 1;
            continue;
        }
        existing_aliases.insert(lower);

        let mut raw_groups = c.groups.clone();
        if let Some(g) = options.group {
            raw_groups.push(g.to_owned());
        }
        let groups = normalize_ssh_groups(&raw_groups);

        let sign_in = options
            .sign_in
            .unwrap_or(if options.credential_id.is_some() {
                "credential"
            } else if c.from_config {
                "ssh_config"
            } else {
                "credential"
            });
        let verified_config_file = if c.from_config
            && let Some(ref raw_cf) = c.config_file
            && !raw_cf.trim().is_empty()
            && let Some(env) = config_env
        {
            verify_trusted_config_file(raw_cf, env, trusted_configs.as_ref())
                .and_then(|p| p.to_str().map(str::to_owned))
        } else {
            None
        };

        let id = generate_uuid_v4()?;
        let mut record = Map::new();
        record.insert("id".to_owned(), Value::String(id.clone()));
        record.insert("alias".to_owned(), Value::String(c.alias.clone()));
        record.insert("host".to_owned(), Value::String(c.host.clone()));
        record.insert("port".to_owned(), Value::from(c.port));
        record.insert("username".to_owned(), Value::String(c.username.clone()));
        record.insert(
            "groups".to_owned(),
            Value::Array(groups.into_iter().map(Value::String).collect()),
        );
        record.insert(
            "tier".to_owned(),
            Value::String(options.tier.unwrap_or(c.tier).to_owned()),
        );
        record.insert("note".to_owned(), Value::String(String::new()));
        record.insert("signIn".to_owned(), Value::String(sign_in.to_owned()));
        record.insert(
            "source".to_owned(),
            Value::String(if c.from_config {
                "ssh_config".to_owned()
            } else {
                "manual".to_owned()
            }),
        );
        if c.from_config
            && let Some(ref jump) = c.jump_alias
            && !jump.is_empty()
        {
            record.insert("proxyJump".to_owned(), Value::String(jump.clone()));
        }
        if let Some(cf) = verified_config_file {
            record.insert("configFile".to_owned(), Value::String(cf));
        }
        if sign_in == "credential"
            && let Some(cid) = options.credential_id
        {
            record.insert("credentialId".to_owned(), Value::String(cid.to_owned()));
        }
        record.insert("updatedAt".to_owned(), Value::from(now));

        let idx = doc.servers.len();
        doc.servers.push(Value::Object(record));
        imported_ids.push(id);
        if let Some(ref jump) = c.jump_alias
            && !jump.is_empty()
        {
            pending_jumps.push((idx, jump.clone()));
        }
    }

    // Second pass: resolve jumpServerId references by alias when present and acyclic.
    let by_alias: HashMap<String, String> = active_servers(&doc.servers)
        .filter_map(|s| {
            Some((
                s.get("alias")?.as_str()?.to_lowercase(),
                s.get("id")?.as_str()?.to_owned(),
            ))
        })
        .collect();
    for (idx, jump_alias) in pending_jumps {
        let Some(jump_id) = by_alias.get(&jump_alias.to_lowercase()).cloned() else {
            continue;
        };
        let Some(server_id) = doc.servers[idx]
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            continue;
        };
        if validate_jump_chain(&doc.servers, Some(&server_id), &jump_id).is_ok()
            && let Some(obj) = doc.servers[idx].as_object_mut()
        {
            obj.insert("jumpServerId".to_owned(), Value::String(jump_id));
        }
    }

    if !imported_ids.is_empty() && first_server {
        doc.enabled = true;
    }
    Ok((imported_ids, skipped_count))
}

fn read_snapshot_with_runtime(
    profile: &Path,
    login_details: bool,
    revision: u64,
    runtime: &SshRuntime<'_>,
) -> Result<Value, &'static str> {
    check_revision_bounds(revision)?;
    check_all_store_paths(profile)?;
    let doc = read_vault_document(profile)?;
    let (encrypted_secrets, plain_text_secrets) =
        check_secrets_metadata(&profile.join(SECRETS_FILE), runtime.cipher.can_encrypt())?;
    project_snapshot_from_doc(
        profile,
        &doc,
        login_details,
        runtime.now_ms,
        encrypted_secrets,
        plain_text_secrets,
        revision,
    )
}

fn active_servers(servers: &[Value]) -> impl Iterator<Item = &Map<String, Value>> {
    servers
        .iter()
        .filter_map(Value::as_object)
        .filter(|obj| is_valid_stored_server(obj) && !is_deleted(obj))
}

fn find_active_server_index(servers: &[Value], id: &str) -> Option<usize> {
    servers.iter().position(|entry| {
        entry.as_object().is_some_and(|obj| {
            is_valid_stored_server(obj)
                && !is_deleted(obj)
                && obj.get("id").and_then(Value::as_str) == Some(id)
        })
    })
}

fn find_active_server<'a>(servers: &'a [Value], id: &str) -> Option<&'a Map<String, Value>> {
    find_active_server_index(servers, id).and_then(|i| servers[i].as_object())
}

fn find_active_credential_index(credentials: &[Value], id: &str) -> Option<usize> {
    credentials.iter().position(|entry| {
        entry.as_object().is_some_and(|obj| {
            is_valid_stored_credential(obj)
                && !is_deleted(obj)
                && obj.get("id").and_then(Value::as_str) == Some(id)
        })
    })
}

fn find_active_credential<'a>(
    credentials: &'a [Value],
    id: &str,
) -> Option<&'a Map<String, Value>> {
    find_active_credential_index(credentials, id).and_then(|i| credentials[i].as_object())
}

fn clear_host_key_review_check(server: &mut Map<String, Value>) {
    let status = server
        .get("lastCheck")
        .and_then(Value::as_object)
        .and_then(|c| c.get("status"))
        .and_then(Value::as_str);
    if matches!(status, Some("new_host_key" | "host_key_changed")) {
        server.remove("lastCheck");
    }
}

fn check_keys(body: &Map<String, Value>, allowed: &[&str]) -> Result<(), &'static str> {
    for key in body.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(UNEXPECTED_FIELD);
        }
    }
    Ok(())
}

fn check_revision_bounds(revision: u64) -> Result<(), &'static str> {
    if revision == 0 {
        return Err(INVALID_REQUEST);
    }
    if revision > MAX_SAFE_REVISION {
        return Err(CONFLICT);
    }
    Ok(())
}

fn bump_revision(revision: u64) -> Result<u64, &'static str> {
    let next = revision.checked_add(1).ok_or(CONFLICT)?;
    if next > MAX_SAFE_REVISION {
        return Err(CONFLICT);
    }
    Ok(next)
}

fn optional_revision(body: &Map<String, Value>) -> Result<Option<u64>, &'static str> {
    if let Some(confirmed) = body.get("confirmed")
        && !confirmed.is_boolean()
    {
        return Err(INVALID_REQUEST);
    }
    let Some(rev) = body.get("expectedRevision") else {
        return Ok(None);
    };
    let n = json_i64_opt(Some(rev)).ok_or(INVALID_REQUEST)?;
    if n < 1 {
        return Err(INVALID_REQUEST);
    }
    let u = u64::try_from(n).map_err(|_| INVALID_REQUEST)?;
    if u > MAX_SAFE_REVISION {
        return Err(INVALID_REQUEST);
    }
    Ok(Some(u))
}

fn check_expected_revision(expected: Option<u64>, current: u64) -> Result<(), &'static str> {
    if let Some(exp) = expected
        && exp != current
    {
        return Err(CONFLICT);
    }
    Ok(())
}

fn primary_group(raw: Option<&Value>) -> Result<Option<String>, &'static str> {
    let Some(val) = raw else {
        return Ok(None);
    };
    let s = val.as_str().ok_or(INVALID_REQUEST)?;
    if !is_safe_string(s, 48) {
        return Err(INVALID_REQUEST);
    }
    let group = s.trim();
    if !group.is_empty() && normalize_ssh_groups(&[group.to_owned()]).len() != 1 {
        return Err(INVALID_REQUEST);
    }
    Ok(Some(group.to_owned()))
}

fn require_safe_str<'a>(value: Option<&'a Value>, max_len: usize) -> Result<&'a str, &'static str> {
    let s = value.and_then(Value::as_str).ok_or(INVALID_REQUEST)?;
    if !is_safe_string(s, max_len) {
        return Err(INVALID_REQUEST);
    }
    Ok(s)
}

fn require_non_empty_safe_str<'a>(
    value: Option<&'a Value>,
    max_len: usize,
) -> Result<&'a str, &'static str> {
    let s = require_safe_str(value, max_len)?;
    if s.is_empty() {
        return Err(INVALID_REQUEST);
    }
    Ok(s)
}

fn require_trimmed_non_empty_safe_str<'a>(
    value: Option<&'a Value>,
    max_len: usize,
) -> Result<&'a str, &'static str> {
    let s = require_safe_str(value, max_len)?;
    if s.trim().is_empty() {
        return Err(INVALID_REQUEST);
    }
    Ok(s)
}

fn parse_id_list(value: Option<&Value>, max_items: usize) -> Result<Vec<String>, &'static str> {
    let arr = value.and_then(Value::as_array).ok_or(INVALID_REQUEST)?;
    if arr.is_empty() || arr.len() > max_items {
        return Err(INVALID_REQUEST);
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        out.push(require_trimmed_non_empty_safe_str(Some(item), MAX_ID_CHARS)?.to_owned());
    }
    Ok(out)
}
