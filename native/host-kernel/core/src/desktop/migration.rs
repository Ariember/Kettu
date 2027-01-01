//! Native Rust desktop migration service (`migration.*` actions).
//!
//! Ports `native/desktop/preview/live-migration.ts`,
//! `src/agent-host/migration/{service,detect,migrator-runner,offline-import,secret-scan,paths}.ts`,
//! `src/agent-host/session-import/{config-dirs,discovery-service,worktree-attribution}.ts`,
//! `src/agent-host/sessions/imports.ts`, and `registerImportConfigDir`.
//!
//! Security boundaries:
//! - Strict allowlist of `migration.*` actions and per-action fields.
//! - Raw `MigrationPlanV1` payloads and single-use `offlineHandle` tokens stay
//!   host-side keyed by opaque UUID `previewId` (30-min TTL, max 16 previews).
//! - Never leaks raw workbench paths or credentials on the wire.
//! - Never mutates external tool directories or executes repo init scripts.
//! - Always creates standalone Bots with zero silent project grants and
//!   strictly paused routines (`enabled: false`).

pub mod apply;
pub mod contract;
pub mod detect;
pub mod offline;
pub mod runner;
pub mod secrets;
pub mod sessions;
pub mod worktree;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

use crate::desktop::agents::catalog::{is_agent_id, is_harness_id};

use self::apply::{
    apply_plan, build_summary, list_existing_bot_identities, needs_offline_package,
    without_unread_workspaces,
};
use self::contract::{
    BotGrantOverride, BotImportOverride, MAX_DISCOVER_LIMIT, MAX_IMPORT_BATCH_CONCURRENCY,
    MAX_IMPORT_BATCH_ITEMS, MigratedBot, MigrationApplyOptions, MigrationCacheStatus,
    MigrationPlanV1, MigrationPreviewSummary, MigratorBadge, SkippedItem, check_only_fields,
    is_absolute_path_str, is_bot_only_migration_plan, is_migration_source_id,
    is_session_import_tier, path_basename, path_key, propose_standalone_bot_identity, random_hex,
    random_uuid_v4, source_label,
};
use self::detect::{DetectEnv, detect_external_workbenches};
use self::offline::{OfflineBotSource, inspect_offline_target};
use self::runner::{clear_cache, get_cache_status, scan_source};
use self::sessions::{
    DiscoverParams, DiscoveredSession, ImportSessionError, ImportSessionParams,
    UnregisteredConfigDir, default_discover_limit, discover_importable, import_session,
    list_active_projects, preview_importable, register_import_config_dir,
    registered_agents_from_raw,
};

const MAX_STORED_PREVIEWS: usize = 16;
const PREVIEW_TTL_MS: u64 = 30 * 60_000;
const MAX_OFFLINE_HANDLES: usize = 32;
const OFFLINE_HANDLE_TTL_MS: u64 = 30 * 60_000;
const MAX_KNOWN_SESSIONS: usize = 1_500;
const MAX_PATH_CHARS: usize = 4_096;
const MAX_QUERY_CHARS: usize = 512;
const MAX_ID_CHARS: usize = 256;
const MAX_NAME_CHARS: usize = 128;

pub struct ServiceOutcome {
    pub reply: Value,
    pub refresh_directory: bool,
    pub reload_settings: bool,
}

struct StoredPreview {
    plan: MigrationPlanV1,
    offline_handle: Option<String>,
    created_at_ms: u64,
}

struct StoredOfflineHandle {
    source: OfflineBotSource,
    expires_at_ms: u64,
}

#[derive(Default)]
pub struct MigrationState {
    previews: HashMap<String, StoredPreview>,
    preview_order: VecDeque<String>,
    offline_handles: HashMap<String, StoredOfflineHandle>,
    offline_order: VecDeque<String>,
    active_scans: HashMap<String, Arc<AtomicBool>>,
    known_sessions: HashMap<String, DiscoveredSession>,
    known_session_order: VecDeque<String>,
    known_config_dirs: HashMap<String, UnregisteredConfigDir>,
    closed: bool,
}

impl MigrationState {
    pub fn is_migration_action(data: &Value) -> bool {
        data.as_object()
            .and_then(|o| o.get("action"))
            .and_then(Value::as_str)
            .is_some_and(|a| a.starts_with("migration."))
    }

    // The broker owns cancellation while a scan runs on a worker.
    pub fn disarm_scan(&mut self, data: &Value) {
        if let Some(id) = data["scanId"].as_str() {
            self.active_scans.remove(id);
        }
    }

    pub fn arm_scan(
        &mut self,
        data: &mut Value,
    ) -> Result<(String, Arc<AtomicBool>), &'static str> {
        let id = parse_scan_id(data.get("scanId"), Self::now_ms())?;
        let flag = Arc::new(AtomicBool::new(false));
        data["scanId"] = json!(id);
        self.active_scans.insert(id.clone(), flag.clone());
        Ok((id, flag))
    }

    pub fn close(&mut self) {
        self.closed = true;
        for flag in self.active_scans.values() {
            flag.store(true, Ordering::Release);
        }
        self.active_scans.clear();
        self.previews.clear();
        self.preview_order.clear();
        self.offline_handles.clear();
        self.offline_order.clear();
        self.known_sessions.clear();
        self.known_session_order.clear();
        self.known_config_dirs.clear();
    }

    fn now_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64
    }

    fn remember_offline_source(
        &mut self,
        source: OfflineBotSource,
        now_ms: u64,
    ) -> Result<String, &'static str> {
        let expired: Vec<String> = self
            .offline_handles
            .iter()
            .filter(|(_, entry)| entry.expires_at_ms <= now_ms)
            .map(|(k, _)| k.clone())
            .collect();
        for key in expired {
            self.offline_handles.remove(&key);
        }
        while self.offline_handles.len() >= MAX_OFFLINE_HANDLES {
            if let Some(oldest) = self.offline_order.pop_front() {
                self.offline_handles.remove(&oldest);
            } else {
                break;
            }
        }
        let handle = random_uuid_v4()?;
        self.offline_handles.insert(
            handle.clone(),
            StoredOfflineHandle {
                source,
                expires_at_ms: now_ms.saturating_add(OFFLINE_HANDLE_TTL_MS),
            },
        );
        self.offline_order.push_back(handle.clone());
        Ok(handle)
    }

    fn take_offline_source(
        &mut self,
        handle: Option<&str>,
        now_ms: u64,
    ) -> Option<StoredOfflineHandle> {
        let key = handle?;
        let entry = self.offline_handles.remove(key)?;
        if entry.expires_at_ms > now_ms {
            Some(entry)
        } else {
            None
        }
    }

    fn remember_preview(
        &mut self,
        plan: MigrationPlanV1,
        offline_handle: Option<String>,
        now_ms: u64,
    ) -> Result<String, &'static str> {
        let expired: Vec<String> = self
            .previews
            .iter()
            .filter(|(_, entry)| now_ms.saturating_sub(entry.created_at_ms) >= PREVIEW_TTL_MS)
            .map(|(k, _)| k.clone())
            .collect();
        for key in expired {
            self.previews.remove(&key);
        }
        while self.previews.len() >= MAX_STORED_PREVIEWS {
            if let Some(oldest) = self.preview_order.pop_front() {
                self.previews.remove(&oldest);
            } else {
                break;
            }
        }
        let preview_id = random_uuid_v4()?;
        self.previews.insert(
            preview_id.clone(),
            StoredPreview {
                plan,
                offline_handle,
                created_at_ms: now_ms,
            },
        );
        self.preview_order.push_back(preview_id.clone());
        Ok(preview_id)
    }

    fn get_preview(
        &mut self,
        preview_id: &str,
        now_ms: u64,
    ) -> Result<&StoredPreview, &'static str> {
        let expired = self
            .previews
            .get(preview_id)
            .is_some_and(|e| now_ms.saturating_sub(e.created_at_ms) >= PREVIEW_TTL_MS);
        if expired {
            self.previews.remove(preview_id);
            return Err("not_found");
        }
        self.previews.get(preview_id).ok_or("not_found")
    }

    fn remember_discovered(
        &mut self,
        sessions: &[DiscoveredSession],
        unregistered_dirs: &[UnregisteredConfigDir],
    ) {
        for dir in unregistered_dirs {
            let key = format!("{}\0{}", dir.harness_id, dir.config_dir);
            self.known_config_dirs.insert(key, dir.clone());
        }
        for s in sessions {
            if self.known_sessions.len() >= MAX_KNOWN_SESSIONS
                && !self.known_sessions.contains_key(&s.dedupe_key)
                && let Some(oldest) = self.known_session_order.pop_front()
            {
                self.known_sessions.remove(&oldest);
            }
            if !self.known_sessions.contains_key(&s.dedupe_key) {
                self.known_session_order.push_back(s.dedupe_key.clone());
            }
            self.known_sessions.insert(s.dedupe_key.clone(), s.clone());
        }
    }

    /// Dispatches a `migration.*` action using the live process environment.
    pub fn service(
        &mut self,
        profile: &Path,
        raw_settings: &Value,
        locale: &str,
        data: &Value,
        on_progress: impl FnMut(Value),
    ) -> Result<ServiceOutcome, &'static str> {
        let env = DetectEnv::from_process();
        self.service_with_env(
            profile,
            raw_settings,
            locale,
            &env,
            Self::now_ms(),
            data,
            on_progress,
        )
    }

    /// Deterministic entrypoint for both production calls and isolated unit tests.
    pub fn service_with_env(
        &mut self,
        profile: &Path,
        raw_settings: &Value,
        locale: &str,
        env: &DetectEnv,
        now_ms: u64,
        data: &Value,
        mut on_progress: impl FnMut(Value),
    ) -> Result<ServiceOutcome, &'static str> {
        if self.closed {
            return Err("operation_restricted");
        }
        let obj = data.as_object().ok_or("invalid_request")?;
        let action = obj
            .get("action")
            .and_then(Value::as_str)
            .ok_or("invalid_request")?;

        match action {
            "migration.detect" => {
                check_only_fields(obj, &[])?;
                let sources: Vec<Value> = detect_external_workbenches(env)
                    .into_iter()
                    .map(|s| {
                        json!({
                            "source": s.source,
                            "label": s.label,
                            "detected": s.detected,
                            "foundCount": s.found_paths.len(),
                            "summaryHint": s.summary_hint,
                        })
                    })
                    .collect();
                let cache = get_cache_status(profile);
                Ok(ServiceOutcome {
                    reply: json!({
                        "action": "migration.detect",
                        "locale": locale,
                        "sources": sources,
                        "cache": cache,
                    }),
                    refresh_directory: false,
                    reload_settings: false,
                })
            }

            "migration.cacheStatus" => {
                check_only_fields(obj, &[])?;
                let cache = get_cache_status(profile);
                Ok(ServiceOutcome {
                    reply: json!({
                        "action": "migration.cacheStatus",
                        "cache": cache,
                    }),
                    refresh_directory: false,
                    reload_settings: false,
                })
            }

            "migration.clearCache" => {
                check_only_fields(obj, &[])?;
                let cleared = clear_cache(profile)?;
                let cache = get_cache_status(profile);
                Ok(ServiceOutcome {
                    reply: json!({
                        "action": "migration.clearCache",
                        "cleared": cleared,
                        "cache": cache,
                    }),
                    refresh_directory: false,
                    reload_settings: false,
                })
            }

            "migration.cancelScan" => {
                check_only_fields(obj, &["scanId"])?;
                let scan_id = parse_scan_id(obj.get("scanId"), now_ms)?;
                let cancelled = if let Some(flag) = self.active_scans.remove(&scan_id) {
                    flag.store(true, Ordering::Release);
                    true
                } else {
                    false
                };
                Ok(ServiceOutcome {
                    reply: json!({
                        "action": "migration.cancelScan",
                        "scanId": scan_id,
                        "cancelled": cancelled,
                    }),
                    refresh_directory: false,
                    reload_settings: false,
                })
            }

            "migration.scan" => {
                check_only_fields(obj, &["scanId", "source", "sourceDir"])?;
                let source = obj
                    .get("source")
                    .and_then(Value::as_str)
                    .filter(|s| is_migration_source_id(s))
                    .ok_or("invalid_request")?;
                let scan_id = parse_scan_id(obj.get("scanId"), now_ms)?;
                let source_dir = optional_absolute_path(obj.get("sourceDir"), env.is_windows)?;
                let use_mirror = raw_settings
                    .get("downloadService")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);

                let cancel = self
                    .active_scans
                    .entry(scan_id.clone())
                    .or_default()
                    .clone();
                let scan_res = scan_source(
                    profile,
                    &scan_id,
                    source,
                    source_dir.as_deref(),
                    use_mirror,
                    &cancel,
                    &mut on_progress,
                );
                self.active_scans.remove(&scan_id);

                let output = scan_res?;
                let plan = without_unread_workspaces(output.plan, None);
                let summary = build_summary(profile, raw_settings, env, &plan)?;
                let migrator = MigratorBadge {
                    version: output.manifest.version,
                    size_bytes: output.manifest.bundle.size_bytes,
                    sha256: output.manifest.bundle.sha256,
                    verified: true,
                };
                let reply = self.project_plan_preview(
                    profile,
                    "migration.scan",
                    &scan_id,
                    plan,
                    Some(&migrator),
                    source,
                    source_label(source),
                    &summary,
                    None,
                    None,
                    now_ms,
                )?;
                Ok(ServiceOutcome {
                    reply,
                    refresh_directory: false,
                    reload_settings: false,
                })
            }

            "migration.inspectOffline" => {
                check_only_fields(obj, &["scanId", "targetPath"])?;
                let scan_id = parse_scan_id(obj.get("scanId"), now_ms)?;
                let target_path = require_absolute_path(obj.get("targetPath"), env.is_windows)?;

                on_progress(json!({
                    "event": "migration.progress",
                    "progress": {
                        "scanId": scan_id,
                        "source": "offline",
                        "stage": "scanning",
                        "percent": 50,
                    },
                }));

                let inspected = match inspect_offline_target(Path::new(&target_path)) {
                    Ok(res) => res,
                    Err(code) => {
                        on_progress(json!({
                            "event": "migration.progress",
                            "progress": {
                                "scanId": scan_id,
                                "source": "offline",
                                "stage": "error",
                                "percent": 0,
                                "message": code,
                            },
                        }));
                        return Err(code);
                    }
                };

                let verified_bot_id = inspected.bot_source.as_ref().map(|s| s.bot_id.as_str());
                let plan = without_unread_workspaces(inspected.plan, verified_bot_id);
                let summary = build_summary(profile, raw_settings, env, &plan)?;
                let offline_handle = match inspected.bot_source {
                    Some(src) if plan.bots.iter().any(needs_offline_package) => {
                        Some(self.remember_offline_source(src, now_ms)?)
                    }
                    _ => None,
                };

                on_progress(json!({
                    "event": "migration.progress",
                    "progress": {
                        "scanId": scan_id,
                        "source": "offline",
                        "stage": "done",
                        "percent": 100,
                    },
                }));

                let target_name = path_basename(&target_path);
                let reply = self.project_plan_preview(
                    profile,
                    "migration.inspectOffline",
                    &scan_id,
                    plan,
                    None,
                    "offline",
                    &inspected.source_label,
                    &summary,
                    offline_handle,
                    Some(&target_name),
                    now_ms,
                )?;
                Ok(ServiceOutcome {
                    reply,
                    refresh_directory: false,
                    reload_settings: false,
                })
            }

            "migration.apply" => {
                check_only_fields(
                    obj,
                    &[
                        "previewId",
                        "importProjects",
                        "importSessions",
                        "importBots",
                        "importRepoInitScripts",
                        "clearCacheAfter",
                        "botOverrides",
                    ],
                )?;
                let preview_id = require_non_empty_string(obj.get("previewId"), MAX_ID_CHARS)?;
                let import_projects = require_bool(obj.get("importProjects"))?;
                let import_sessions = require_bool(obj.get("importSessions"))?;
                let import_bots = require_bool(obj.get("importBots"))?;
                let import_repo_init_scripts = require_bool(obj.get("importRepoInitScripts"))?;
                let clear_cache_after = optional_bool(obj.get("clearCacheAfter"))?.unwrap_or(true);

                let (plan, offline_handle) = {
                    let stored = self.get_preview(&preview_id, now_ms)?;
                    (stored.plan.clone(), stored.offline_handle.clone())
                };

                let bot_overrides = match obj.get("botOverrides") {
                    None => None,
                    Some(raw_overrides) => {
                        let arr = raw_overrides.as_array().ok_or("invalid_request")?;
                        if arr.len() > 200 {
                            return Err("invalid_request");
                        }
                        let valid_bot_ids: HashSet<&str> =
                            plan.bots.iter().map(|b| b.id.as_str()).collect();
                        let active_projects = list_active_projects(profile);
                        let project_by_key: HashMap<String, (String, String)> = active_projects
                            .into_iter()
                            .map(|(p, n)| (path_key(&p, env.is_windows), (p, n)))
                            .collect();

                        let mut parsed = Vec::with_capacity(arr.len());
                        for raw_ov in arr {
                            let ov = raw_ov.as_object().ok_or("invalid_request")?;
                            for key in ov.keys() {
                                if !matches!(key.as_str(), "botId" | "name" | "handle" | "grants") {
                                    return Err("unexpected_field");
                                }
                            }
                            let bot_id = require_non_empty_string(ov.get("botId"), MAX_ID_CHARS)?;
                            if !valid_bot_ids.contains(bot_id.as_str()) {
                                return Err("invalid_request");
                            }
                            let name = optional_string(ov.get("name"), MAX_NAME_CHARS)?;
                            let handle = optional_string(ov.get("handle"), MAX_NAME_CHARS)?;
                            let mut grants = Vec::new();
                            if let Some(raw_grants) = ov.get("grants") {
                                let g_arr = raw_grants.as_array().ok_or("invalid_request")?;
                                if g_arr.len() > 200 {
                                    return Err("invalid_request");
                                }
                                for raw_g in g_arr {
                                    let g_obj = raw_g.as_object().ok_or("invalid_request")?;
                                    for key in g_obj.keys() {
                                        if !matches!(key.as_str(), "path" | "access") {
                                            return Err("unexpected_field");
                                        }
                                    }
                                    let grant_path =
                                        require_absolute_path(g_obj.get("path"), env.is_windows)?;
                                    let access = g_obj
                                        .get("access")
                                        .and_then(Value::as_str)
                                        .ok_or("invalid_request")?;
                                    let level = match access {
                                        "read" => "read",
                                        "write" => "full",
                                        _ => return Err("invalid_request"),
                                    };
                                    let g_key = path_key(&grant_path, env.is_windows);
                                    let (proj_path, proj_name) =
                                        project_by_key.get(&g_key).ok_or("invalid_request")?;
                                    grants.push(BotGrantOverride {
                                        path: proj_path.clone(),
                                        name: proj_name.clone(),
                                        level: level.to_owned(),
                                    });
                                }
                            }
                            let plan_avatar = plan
                                .bots
                                .iter()
                                .find(|b| b.id == bot_id)
                                .and_then(|b| b.avatar.clone());
                            parsed.push(BotImportOverride {
                                bot_id,
                                name,
                                handle,
                                avatar: plan_avatar,
                                grants,
                            });
                        }
                        Some(parsed)
                    }
                };

                let chosen_ids: Option<HashSet<&str>> = bot_overrides
                    .as_ref()
                    .filter(|v| !v.is_empty())
                    .map(|v| v.iter().map(|o| o.bot_id.as_str()).collect());
                let waiting_bots: Vec<&MigratedBot> = if import_bots {
                    plan.bots
                        .iter()
                        .filter(|b| {
                            needs_offline_package(b)
                                && chosen_ids
                                    .as_ref()
                                    .is_none_or(|ids| ids.contains(b.id.as_str()))
                        })
                        .collect()
                } else {
                    Vec::new()
                };

                let taken_offline = if !waiting_bots.is_empty() {
                    let taken = self
                        .take_offline_source(offline_handle.as_deref(), now_ms)
                        .ok_or("not_found")?;
                    if waiting_bots.iter().any(|b| b.id != taken.source.bot_id) {
                        if let Some(ref h) = offline_handle {
                            self.offline_handles.insert(h.clone(), taken);
                        }
                        return Err("not_found");
                    }
                    Some(taken)
                } else {
                    None
                };

                let apply_opts = MigrationApplyOptions {
                    import_projects,
                    import_sessions,
                    import_bots,
                    import_repo_init_scripts,
                    clear_cache_after,
                    bot_overrides,
                };
                let pkg_path = taken_offline.as_ref().map(|t| t.source.path.clone());
                let apply_res = apply_plan(
                    profile,
                    raw_settings,
                    env,
                    &plan,
                    &apply_opts,
                    pkg_path.as_ref(),
                    now_ms,
                );

                let (receipt, offline_restored) = match apply_res {
                    Ok(ok) => ok,
                    Err(code) => {
                        if let (Some(h), Some(taken)) = (offline_handle, taken_offline) {
                            self.offline_handles.insert(h, taken);
                        }
                        return Err(code);
                    }
                };
                if !offline_restored && let (Some(h), Some(taken)) = (offline_handle, taken_offline)
                {
                    self.offline_handles.insert(h, taken);
                }

                // Single-use previewId is consumed after apply succeeds.
                self.previews.remove(&preview_id);
                let cache = get_cache_status(profile);
                let mutated_catalog = receipt.projects_added > 0
                    || receipt.sessions_imported > 0
                    || receipt.repo_init_scripts_saved > 0
                    || receipt.bots_created > 0
                    || receipt.bot_routines_created_paused > 0;

                let wire_skipped: Vec<Value> = receipt
                    .skipped_items
                    .iter()
                    .map(|item| {
                        json!({
                            "source": item.source,
                            "category": item.category,
                            "label": item.label,
                            "reason": item.reason,
                        })
                    })
                    .collect();
                let wire_warnings: Vec<Value> = receipt
                    .warnings
                    .iter()
                    .map(|w| {
                        json!({
                            "source": w.source,
                            "code": w.code,
                            "label": w.label,
                            "message": w.message,
                        })
                    })
                    .collect();

                Ok(ServiceOutcome {
                    reply: json!({
                        "action": "migration.apply",
                        "previewId": preview_id,
                        "receipt": {
                            "projectsAdded": receipt.projects_added,
                            "projectsSkipped": receipt.projects_skipped,
                            "projectsRepeated": receipt.projects_repeated,
                            "projectsFailed": receipt.projects_failed,
                            "sessionsImported": receipt.sessions_imported,
                            "sessionsNativeImported": receipt.sessions_native_imported,
                            "sessionsReplicaImported": receipt.sessions_replica_imported,
                            "sessionsSkipped": receipt.sessions_skipped,
                            "sessionsFailed": receipt.sessions_failed,
                            "botsCreated": receipt.bots_created,
                            "botMemoriesImported": receipt.bot_memories_imported,
                            "botRoutinesCreatedPaused": receipt.bot_routines_created_paused,
                            "repoInitScriptsSaved": receipt.repo_init_scripts_saved,
                            "skippedItems": wire_skipped,
                            "warnings": wire_warnings,
                            "cacheCleared": receipt.cache_cleared,
                            "errors": receipt.errors,
                            "createdBotIds": receipt.created_bot_ids,
                        },
                        "cache": cache,
                    }),
                    refresh_directory: mutated_catalog,
                    reload_settings: false,
                })
            }

            "migration.discoverSessions" => {
                check_only_fields(
                    obj,
                    &[
                        "projectPath",
                        "harnessIds",
                        "query",
                        "hideEmpty",
                        "hideImported",
                        "includeUnregistered",
                        "includeProtocol",
                        "limit",
                        "cursor",
                    ],
                )?;
                let project_path = match obj.get("projectPath") {
                    None | Some(Value::Null) => None,
                    Some(v) => Some(require_absolute_path(Some(v), env.is_windows)?),
                };
                let harness_ids = match obj.get("harnessIds") {
                    None => None,
                    Some(v) => {
                        let arr = v.as_array().ok_or("invalid_request")?;
                        if arr.len() > 32 {
                            return Err("invalid_request");
                        }
                        let mut out = Vec::with_capacity(arr.len());
                        for item in arr {
                            let h = item
                                .as_str()
                                .filter(|s| is_harness_id(s))
                                .ok_or("invalid_request")?;
                            out.push(h.to_owned());
                        }
                        Some(out)
                    }
                };
                let query = optional_string(obj.get("query"), MAX_QUERY_CHARS)?;
                let hide_empty = optional_bool(obj.get("hideEmpty"))?.unwrap_or(false);
                let hide_imported = optional_bool(obj.get("hideImported"))?.unwrap_or(false);
                let include_unregistered =
                    optional_bool(obj.get("includeUnregistered"))?.unwrap_or(true);
                let include_protocol = optional_bool(obj.get("includeProtocol"))?.unwrap_or(true);
                let limit = match obj.get("limit") {
                    None => default_discover_limit(),
                    Some(v) => {
                        let n = v
                            .as_u64()
                            .filter(|&n| n >= 1)
                            .and_then(|n| usize::try_from(n).ok())
                            .ok_or("invalid_request")?;
                        n.min(MAX_DISCOVER_LIMIT)
                    }
                };
                let cursor = optional_string(obj.get("cursor"), 512)?;

                let discovered = discover_importable(
                    profile,
                    raw_settings,
                    env,
                    &DiscoverParams {
                        project_path: project_path.clone(),
                        harness_ids,
                        query: query.clone(),
                        hide_empty,
                        hide_imported,
                        include_unregistered,
                        include_protocol,
                        limit,
                        cursor,
                    },
                )?;

                self.remember_discovered(
                    &discovered.sessions,
                    &discovered.unregistered_config_dirs,
                );

                let continue_agents: Vec<Value> = registered_agents_from_raw(raw_settings)
                    .into_iter()
                    .filter(|a| !a.disabled)
                    .map(|a| {
                        json!({
                            "id": a.id,
                            "harnessId": a.harness_id,
                            "name": a.name,
                        })
                    })
                    .collect();

                Ok(ServiceOutcome {
                    reply: json!({
                        "action": "migration.discoverSessions",
                        "sessions": discovered.sessions,
                        "projects": discovered.projects,
                        "unregisteredConfigDirs": discovered.unregistered_config_dirs,
                        "warnings": discovered.warnings,
                        "total": discovered.total,
                        "nextCursor": discovered.next_cursor,
                        "continueAgents": continue_agents,
                        "query": query.unwrap_or_default(),
                        "projectPath": project_path,
                    }),
                    refresh_directory: false,
                    reload_settings: false,
                })
            }

            "migration.previewSession" => {
                check_only_fields(
                    obj,
                    &[
                        "dedupeKey",
                        "harnessId",
                        "nativeSessionId",
                        "agentId",
                        "configDir",
                        "cwd",
                    ],
                )?;
                let dedupe_key = optional_dedupe_key(obj.get("dedupeKey"), 1024)?;
                let known = dedupe_key
                    .as_deref()
                    .and_then(|k| self.known_sessions.get(k))
                    .cloned();
                let harness_id = obj
                    .get("harnessId")
                    .and_then(Value::as_str)
                    .or_else(|| known.as_ref().map(|k| k.harness_id.as_str()))
                    .filter(|s| is_harness_id(s))
                    .ok_or("invalid_request")?;
                let native_session_id = optional_string(obj.get("nativeSessionId"), 512)?
                    .or_else(|| known.as_ref().map(|k| k.acp_session_id.clone()))
                    .ok_or("invalid_request")?;
                let agent_id = match obj.get("agentId") {
                    None => known.as_ref().and_then(|k| k.agent_id.clone()),
                    Some(Value::Null) => None,
                    Some(v) => {
                        let s = v
                            .as_str()
                            .filter(|s| is_agent_id(s))
                            .ok_or("invalid_request")?;
                        Some(s.to_owned())
                    }
                };
                let config_dir =
                    known
                        .as_ref()
                        .and_then(|k| k.config_dir.clone())
                        .or(optional_absolute_path(
                            obj.get("configDir"),
                            env.is_windows,
                        )?);
                let cwd = known
                    .as_ref()
                    .and_then(|k| k.cwd.clone())
                    .or(optional_absolute_path(obj.get("cwd"), env.is_windows)?);

                let preview = preview_importable(
                    profile,
                    raw_settings,
                    env,
                    harness_id,
                    &native_session_id,
                    agent_id.as_deref(),
                    config_dir.as_deref(),
                    cwd.as_deref(),
                    known.as_ref(),
                )?;
                Ok(ServiceOutcome {
                    reply: json!({
                        "action": "migration.previewSession",
                        "preview": preview,
                    }),
                    refresh_directory: false,
                    reload_settings: false,
                })
            }

            "migration.importSession" => {
                check_only_fields(
                    obj,
                    &[
                        "dedupeKey",
                        "harnessId",
                        "agentId",
                        "acpSessionId",
                        "projectPath",
                        "overrideCwd",
                        "configDir",
                        "fork",
                        "tier",
                        "continueWithAgentId",
                        "autoAddProject",
                        "remoteSessionId",
                        "noProject",
                    ],
                )?;
                let dedupe_key = optional_dedupe_key(obj.get("dedupeKey"), 1024)?;
                let known = dedupe_key
                    .as_deref()
                    .and_then(|k| self.known_sessions.get(k))
                    .cloned();
                let harness_id = obj
                    .get("harnessId")
                    .and_then(Value::as_str)
                    .or_else(|| known.as_ref().map(|k| k.harness_id.as_str()))
                    .filter(|s| is_harness_id(s))
                    .ok_or("invalid_request")?
                    .to_owned();
                let acp_session_id = optional_string(obj.get("acpSessionId"), 512)?
                    .or_else(|| known.as_ref().map(|k| k.acp_session_id.clone()))
                    .ok_or("invalid_request")?;
                let continue_with_agent_id = match obj.get("continueWithAgentId") {
                    None => None,
                    Some(v) => {
                        let s = v
                            .as_str()
                            .filter(|s| is_agent_id(s))
                            .ok_or("invalid_request")?;
                        Some(s.to_owned())
                    }
                };
                let agent_id = match obj.get("agentId") {
                    Some(v) => v
                        .as_str()
                        .filter(|s| is_agent_id(s))
                        .ok_or("invalid_request")?
                        .to_owned(),
                    None => known
                        .as_ref()
                        .and_then(|k| k.agent_id.clone())
                        .or_else(|| continue_with_agent_id.clone())
                        .unwrap_or_else(|| harness_id.clone()),
                };
                if !is_agent_id(&agent_id) {
                    return Err("invalid_request");
                }
                let tier = match obj.get("tier") {
                    Some(v) => {
                        let s = v
                            .as_str()
                            .filter(|s| is_session_import_tier(s))
                            .ok_or("invalid_request")?;
                        Some(s.to_owned())
                    }
                    None if continue_with_agent_id.is_some() => Some("replica".to_owned()),
                    None => known.as_ref().map(|k| k.tier.clone()),
                };
                let no_project = optional_bool(obj.get("noProject"))?.unwrap_or(false);
                let override_cwd = optional_absolute_path(obj.get("overrideCwd"), env.is_windows)?;
                let project_path = if no_project {
                    Some(None)
                } else if let Some(ref cwd) = override_cwd {
                    Some(Some(cwd.clone()))
                } else {
                    match obj.get("projectPath") {
                        Some(Value::Null) => Some(None),
                        Some(v) => Some(Some(require_absolute_path(Some(v), env.is_windows)?)),
                        None => known
                            .as_ref()
                            .and_then(|k| {
                                k.attributed_project_path.clone().or_else(|| k.cwd.clone())
                            })
                            .map(Some),
                    }
                };
                let config_dir =
                    known
                        .as_ref()
                        .and_then(|k| k.config_dir.clone())
                        .or(optional_absolute_path(
                            obj.get("configDir"),
                            env.is_windows,
                        )?);
                let remote_session_id = optional_string(obj.get("remoteSessionId"), 512)?
                    .or_else(|| known.as_ref().and_then(|k| k.remote_session_id.clone()));
                let fork = optional_bool(obj.get("fork"))?.unwrap_or(false);
                let auto_add_project = optional_bool(obj.get("autoAddProject"))?.unwrap_or(true);

                let wire_dedupe_key =
                    dedupe_key.or_else(|| known.as_ref().map(|k| k.dedupe_key.clone()));

                let params = ImportSessionParams {
                    agent_id,
                    source_harness_id: harness_id,
                    acp_session_id,
                    project_path,
                    override_cwd,
                    config_dir,
                    fork,
                    tier,
                    continue_with_agent_id,
                    auto_add_project,
                    remote_session_id,
                    no_project,
                    title: None,
                    model: None,
                    created_at: None,
                    updated_at: None,
                    external_worktree: false,
                    replica_turns: None,
                    source_file_hint: known.as_ref().and_then(|k| k.source_file.clone()),
                };

                match import_session(profile, raw_settings, env, params, known.as_ref(), now_ms) {
                    Ok(summary) => Ok(ServiceOutcome {
                        reply: json!({
                            "action": "migration.importSession",
                            "ok": true,
                            "dedupeKey": wire_dedupe_key,
                            "session": {
                                "id": summary.id,
                                "title": summary.title,
                                "projectPath": summary.project_path,
                                "agentId": summary.agent_id,
                                "scratch": summary.scratch,
                            },
                        }),
                        refresh_directory: true,
                        reload_settings: false,
                    }),
                    Err(ImportSessionError::CwdMissing {
                        missing_cwd,
                        message,
                    }) => Ok(ServiceOutcome {
                        reply: json!({
                            "action": "migration.importSession",
                            "ok": false,
                            "dedupeKey": wire_dedupe_key,
                            "errorCode": "cwd_missing",
                            "needsOverrideCwd": true,
                            "missingCwd": missing_cwd,
                            "message": message,
                        }),
                        refresh_directory: false,
                        reload_settings: false,
                    }),
                    Err(ImportSessionError::UnregisteredConfigDir { .. }) => {
                        Err("operation_restricted")
                    }
                    Err(ImportSessionError::Code(code, _)) => Err(code),
                }
            }

            "migration.importBatch" => {
                check_only_fields(obj, &["items", "concurrency", "autoAddProject"])?;
                let raw_items = obj
                    .get("items")
                    .and_then(Value::as_array)
                    .filter(|a| !a.is_empty() && a.len() <= MAX_IMPORT_BATCH_ITEMS)
                    .ok_or("invalid_request")?;
                if let Some(c) = obj.get("concurrency") {
                    let n = c
                        .as_u64()
                        .filter(|&n| n >= 1)
                        .and_then(|n| usize::try_from(n).ok())
                        .ok_or("invalid_request")?;
                    let _bounded = n.min(MAX_IMPORT_BATCH_CONCURRENCY);
                }
                let default_auto_add = optional_bool(obj.get("autoAddProject"))?.unwrap_or(true);

                // Validate all items up front before mutating anything.
                let mut validated_items = Vec::with_capacity(raw_items.len());
                for raw_item in raw_items {
                    let item = raw_item.as_object().ok_or("invalid_request")?;
                    for key in item.keys() {
                        if !matches!(
                            key.as_str(),
                            "clientKey"
                                | "dedupeKey"
                                | "harnessId"
                                | "agentId"
                                | "acpSessionId"
                                | "projectPath"
                                | "overrideCwd"
                                | "configDir"
                                | "fork"
                                | "tier"
                                | "continueWithAgentId"
                                | "autoAddProject"
                                | "remoteSessionId"
                        ) {
                            return Err("unexpected_field");
                        }
                    }
                    let dedupe_key = optional_dedupe_key(item.get("dedupeKey"), 1024)?;
                    let known = dedupe_key
                        .as_deref()
                        .and_then(|k| self.known_sessions.get(k))
                        .cloned();
                    let client_key = optional_dedupe_key(item.get("clientKey"), 1024)?
                        .or_else(|| dedupe_key.clone());
                    let acp_session_id = optional_string(item.get("acpSessionId"), 512)?
                        .or_else(|| known.as_ref().map(|k| k.acp_session_id.clone()))
                        .ok_or("invalid_request")?;
                    let harness_id = match item.get("harnessId") {
                        Some(v) => Some(
                            v.as_str()
                                .filter(|s| is_harness_id(s))
                                .ok_or("invalid_request")?
                                .to_owned(),
                        ),
                        None => known.as_ref().map(|k| k.harness_id.clone()),
                    };
                    let agent_id = match item.get("agentId") {
                        Some(v) => Some(
                            v.as_str()
                                .filter(|s| is_agent_id(s))
                                .ok_or("invalid_request")?
                                .to_owned(),
                        ),
                        None => known.as_ref().and_then(|k| k.agent_id.clone()),
                    };
                    let tier = match item.get("tier") {
                        Some(v) => Some(
                            v.as_str()
                                .filter(|s| is_session_import_tier(s))
                                .ok_or("invalid_request")?
                                .to_owned(),
                        ),
                        None => known.as_ref().map(|k| k.tier.clone()),
                    };
                    let continue_with = match item.get("continueWithAgentId") {
                        Some(v) => Some(
                            v.as_str()
                                .filter(|s| is_agent_id(s))
                                .ok_or("invalid_request")?
                                .to_owned(),
                        ),
                        None => None,
                    };
                    let override_cwd =
                        optional_absolute_path(item.get("overrideCwd"), env.is_windows)?;
                    let project_path = if let Some(ref cwd) = override_cwd {
                        Some(Some(cwd.clone()))
                    } else {
                        match item.get("projectPath") {
                            Some(Value::Null) => Some(None),
                            Some(v) => Some(Some(require_absolute_path(Some(v), env.is_windows)?)),
                            None => known
                                .as_ref()
                                .and_then(|k| {
                                    k.attributed_project_path.clone().or_else(|| k.cwd.clone())
                                })
                                .map(Some),
                        }
                    };
                    let config_dir = known.as_ref().and_then(|k| k.config_dir.clone()).or(
                        optional_absolute_path(item.get("configDir"), env.is_windows)?,
                    );
                    let fork = optional_bool(item.get("fork"))?.unwrap_or(false);
                    let item_auto_add =
                        optional_bool(item.get("autoAddProject"))?.unwrap_or(default_auto_add);
                    let remote_session_id = optional_string(item.get("remoteSessionId"), 512)?
                        .or_else(|| known.as_ref().and_then(|k| k.remote_session_id.clone()));

                    validated_items.push((
                        client_key,
                        acp_session_id,
                        harness_id,
                        agent_id,
                        tier,
                        continue_with,
                        override_cwd,
                        project_path,
                        config_dir,
                        fork,
                        item_auto_add,
                        remote_session_id,
                        known,
                    ));
                }

                let registered_before: HashSet<String> = list_active_projects(profile)
                    .into_iter()
                    .map(|(p, _)| path_key(&p, env.is_windows))
                    .collect();
                let mut added_projects_seen = HashSet::new();
                let mut added_projects = Vec::new();
                let mut imported_count = 0usize;
                let mut failed_count = 0usize;
                let mut results = Vec::with_capacity(validated_items.len());

                for (
                    index,
                    (
                        client_key,
                        acp_session_id,
                        harness_id,
                        agent_id,
                        tier,
                        continue_with,
                        override_cwd,
                        project_path,
                        config_dir,
                        fork,
                        item_auto_add,
                        remote_session_id,
                        known,
                    ),
                ) in validated_items.into_iter().enumerate()
                {
                    let Some(effective_agent) = agent_id
                        .or_else(|| harness_id.clone())
                        .or_else(|| continue_with.clone())
                    else {
                        failed_count += 1;
                        results.push(json!({
                            "index": index,
                            "clientKey": client_key,
                            "acpSessionId": acp_session_id,
                            "ok": false,
                            "tier": Value::Null,
                            "session": Value::Null,
                            "error": {
                                "code": "invalid_params",
                                "message": "agentId, continueWithAgentId, or harnessId is required",
                                "needsOverrideCwd": false,
                                "missingCwd": Value::Null,
                            },
                        }));
                        continue;
                    };
                    let source_harness = harness_id.unwrap_or_else(|| {
                        crate::desktop::agents::catalog::harness_of(&effective_agent).to_owned()
                    });
                    let no_project = matches!(project_path, Some(None));
                    let params = ImportSessionParams {
                        agent_id: effective_agent,
                        source_harness_id: source_harness,
                        acp_session_id: acp_session_id.clone(),
                        project_path,
                        override_cwd,
                        config_dir,
                        fork,
                        tier,
                        continue_with_agent_id: continue_with,
                        auto_add_project: item_auto_add,
                        remote_session_id,
                        no_project,
                        title: None,
                        model: None,
                        created_at: None,
                        updated_at: None,
                        external_worktree: false,
                        replica_turns: None,
                        source_file_hint: known.as_ref().and_then(|k| k.source_file.clone()),
                    };

                    match import_session(profile, raw_settings, env, params, known.as_ref(), now_ms)
                    {
                        Ok(summary) => {
                            imported_count += 1;
                            if item_auto_add && !summary.scratch {
                                let pk = path_key(&summary.project_path, env.is_windows);
                                if !registered_before.contains(&pk)
                                    && added_projects_seen.insert(pk)
                                {
                                    added_projects.push(summary.project_path.clone());
                                }
                            }
                            results.push(json!({
                                "index": index,
                                "clientKey": client_key,
                                "acpSessionId": acp_session_id,
                                "ok": true,
                                "tier": summary.tier,
                                "session": {
                                    "id": summary.id,
                                    "title": summary.title,
                                    "projectPath": summary.project_path,
                                    "agentId": summary.agent_id,
                                    "scratch": summary.scratch,
                                },
                                "error": Value::Null,
                            }));
                        }
                        Err(ImportSessionError::CwdMissing {
                            missing_cwd,
                            message,
                        }) => {
                            failed_count += 1;
                            results.push(json!({
                                "index": index,
                                "clientKey": client_key,
                                "acpSessionId": acp_session_id,
                                "ok": false,
                                "tier": Value::Null,
                                "session": Value::Null,
                                "error": {
                                    "code": "cwd_missing",
                                    "message": message,
                                    "needsOverrideCwd": true,
                                    "missingCwd": missing_cwd,
                                },
                            }));
                        }
                        Err(ImportSessionError::UnregisteredConfigDir { message, .. }) => {
                            failed_count += 1;
                            results.push(json!({
                                "index": index,
                                "clientKey": client_key,
                                "acpSessionId": acp_session_id,
                                "ok": false,
                                "tier": Value::Null,
                                "session": Value::Null,
                                "error": {
                                    "code": "unregistered_config_dir",
                                    "message": message,
                                    "needsOverrideCwd": false,
                                    "missingCwd": Value::Null,
                                },
                            }));
                        }
                        Err(ImportSessionError::Code(code, message)) => {
                            failed_count += 1;
                            let wire_code = match code {
                                "not_found" => "not_found",
                                "agent_unavailable" => "agent_unavailable",
                                "session_busy" => "busy",
                                "invalid_request" => "invalid_params",
                                "operation_restricted" => "restricted",
                                "unsupported_version" => "unsupported_version",
                                _ => "internal",
                            };
                            results.push(json!({
                                "index": index,
                                "clientKey": client_key,
                                "acpSessionId": acp_session_id,
                                "ok": false,
                                "tier": Value::Null,
                                "session": Value::Null,
                                "error": {
                                    "code": wire_code,
                                    "message": message,
                                    "needsOverrideCwd": false,
                                    "missingCwd": Value::Null,
                                },
                            }));
                        }
                    }
                }

                Ok(ServiceOutcome {
                    reply: json!({
                        "action": "migration.importBatch",
                        "importedCount": imported_count,
                        "failedCount": failed_count,
                        "addedProjects": added_projects,
                        "results": results,
                    }),
                    refresh_directory: imported_count > 0,
                    reload_settings: false,
                })
            }

            "migration.registerConfigDir" => {
                check_only_fields(obj, &["harnessId", "configDir", "name"])?;
                let harness_id = obj
                    .get("harnessId")
                    .and_then(Value::as_str)
                    .filter(|s| is_harness_id(s))
                    .ok_or("invalid_request")?;
                let requested_dir = require_absolute_path(obj.get("configDir"), env.is_windows)?;
                let known_key = format!("{harness_id}\0{requested_dir}");
                let known = self.known_config_dirs.get(&known_key).cloned();
                let config_dir = known
                    .as_ref()
                    .map(|k| k.config_dir.clone())
                    .unwrap_or(requested_dir);
                let name = optional_string(obj.get("name"), MAX_NAME_CHARS)?
                    .or_else(|| known.map(|k| k.suggested_name));

                let result = register_import_config_dir(
                    profile,
                    raw_settings,
                    env,
                    harness_id,
                    &config_dir,
                    name.as_deref(),
                )?;
                Ok(ServiceOutcome {
                    reply: json!({
                        "action": "migration.registerConfigDir",
                        "agentId": result.agent_id,
                        "name": result.name,
                        "configDir": result.config_dir,
                        "alreadyRegistered": result.already_registered,
                    }),
                    refresh_directory: false,
                    reload_settings: !result.already_registered,
                })
            }

            _ => Err("unsupported_op"),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn project_plan_preview(
        &mut self,
        profile: &Path,
        action: &str,
        scan_id: &str,
        plan: MigrationPlanV1,
        migrator: Option<&MigratorBadge>,
        source_kind: &str,
        source_label_str: &str,
        summary: &MigrationPreviewSummary,
        offline_handle: Option<String>,
        target_name: Option<&str>,
        now_ms: u64,
    ) -> Result<Value, &'static str> {
        let is_bot_only = is_bot_only_migration_plan(&plan);
        let has_bots = !plan.bots.is_empty();
        let existing_bots = if has_bots {
            list_existing_bot_identities(profile)
        } else {
            Vec::new()
        };
        let active_projects = if has_bots {
            list_active_projects(profile)
        } else {
            Vec::new()
        };

        let bots: Vec<Value> = plan
            .bots
            .iter()
            .map(|bot| project_bot_candidate(&plan, bot, &existing_bots))
            .collect();
        let projects: Vec<Value> = active_projects
            .into_iter()
            .map(|(path, name)| json!({ "path": path, "name": name }))
            .collect();
        let warnings: Vec<Value> = plan
            .warnings
            .iter()
            .map(|w| {
                json!({
                    "source": w.source,
                    "code": w.code,
                    "label": w.label,
                    "message": w.message,
                })
            })
            .collect();
        let skipped_items: Vec<Value> = summary
            .skipped_items
            .iter()
            .map(|item| {
                json!({
                    "source": item.source,
                    "category": item.category,
                    "label": item.label,
                    "reason": item.reason,
                })
            })
            .collect();

        let preview_id = self.remember_preview(plan, offline_handle, now_ms)?;

        let mut payload = Map::new();
        payload.insert("action".to_owned(), json!(action));
        payload.insert("scanId".to_owned(), json!(scan_id));
        payload.insert("previewId".to_owned(), json!(preview_id));
        payload.insert("sourceKind".to_owned(), json!(source_kind));
        payload.insert("sourceLabel".to_owned(), json!(source_label_str));
        payload.insert("isBotOnly".to_owned(), json!(is_bot_only));
        if let Some(t_name) = target_name {
            payload.insert("targetName".to_owned(), json!(t_name));
        }
        payload.insert(
            "migrator".to_owned(),
            match migrator {
                Some(m) => json!({
                    "version": m.version,
                    "sizeBytes": m.size_bytes,
                    "sha256Prefix": &m.sha256[..m.sha256.len().min(12)],
                    "verified": m.verified,
                }),
                None => Value::Null,
            },
        );
        payload.insert(
            "summary".to_owned(),
            json!({
                "projectsTotal": summary.projects_total,
                "projectsNew": summary.projects_new,
                "projectsAlreadyAdded": summary.projects_already_added,
                "projectsRepeated": summary.projects_repeated,
                "projectNames": summary.project_names,
                "externalWorktreesCount": summary.external_worktrees_count,
                "sessionsTotal": summary.sessions_total,
                "sessionsNew": summary.sessions_new,
                "sessionsAlreadyImported": summary.sessions_already_imported,
                "sessionsNativeCount": summary.sessions_native_count,
                "sessionsReplicaCount": summary.sessions_replica_count,
                "botsTotal": summary.bots_total,
                "botNames": summary.bot_names,
                "botMemoriesCount": summary.bot_memories_count,
                "botSkillRefsCount": summary.bot_skill_refs_count,
                "botPausedRoutinesCount": summary.bot_paused_routines_count,
                "repoInitScriptsCount": summary.repo_init_scripts_count,
                "repoInitScriptFilenames": summary.repo_init_script_filenames,
                "repoInitScriptPreviews": summary.repo_init_script_previews,
                "skippedCount": summary.skipped_count,
                "skippedItems": skipped_items,
            }),
        );
        payload.insert("bots".to_owned(), Value::Array(bots));
        payload.insert("projects".to_owned(), Value::Array(projects));
        payload.insert("warnings".to_owned(), Value::Array(warnings));
        Ok(Value::Object(payload))
    }
}

fn skipped_items_for_bot<'a>(plan: &'a MigrationPlanV1, bot: &MigratedBot) -> Vec<&'a SkippedItem> {
    let bot_prefix = bot.source_path.replace('\\', "/").to_ascii_lowercase();
    let bot_prefix_slash = format!("{bot_prefix}/");
    plan.skipped
        .iter()
        .filter(|item| {
            if item.source != bot.source {
                return false;
            }
            match item.path.as_deref() {
                None => plan.bots.len() == 1,
                Some(p) => {
                    let norm = p.replace('\\', "/").to_ascii_lowercase();
                    norm == bot_prefix || norm.starts_with(&bot_prefix_slash)
                }
            }
        })
        .collect()
}

fn project_bot_candidate(
    plan: &MigrationPlanV1,
    bot: &MigratedBot,
    existing_bots: &[(String, String)],
) -> Value {
    let proposed = propose_standalone_bot_identity(&bot.name, &bot.handle, existing_bots);
    let skipped = skipped_items_for_bot(plan, bot);
    let secret_memory_labels: Vec<&str> = skipped
        .iter()
        .filter(|item| item.category == "secret-memory")
        .map(|item| item.label.as_str())
        .collect();
    let skipped_credential_count = skipped
        .iter()
        .filter(|item| matches!(item.category.as_str(), "credential" | "auth-home"))
        .count();
    let origin = bot
        .origin
        .as_deref()
        .unwrap_or(if plan.migrator_version == "offline-zip" {
            "kettu-zip"
        } else if plan.migrator_version == "offline-folder" {
            "folder"
        } else {
            bot.source.as_str()
        });
    let role_source =
        bot.role_source
            .as_deref()
            .unwrap_or(if !bot.role_markdown.trim().is_empty() {
                "ROLE.md"
            } else {
                "none"
            });
    json!({
        "id": bot.id,
        "source": bot.source,
        "origin": origin,
        "name": bot.name,
        "handle": bot.handle,
        "proposedName": proposed.name,
        "proposedHandle": proposed.handle,
        "collided": proposed.collided,
        "existingName": proposed.existing_name,
        "description": bot.description,
        "roleSource": role_source,
        "roleChars": bot.role_markdown.encode_utf16().count(),
        "memoriesCount": bot.memories.len(),
        "skillRefsCount": bot.skill_refs.len(),
        "routinesCount": bot.routines.len(),
        "workspaceFileCount": bot.workspace_file_count.unwrap_or(0),
        "workspaceMarkdownCount": bot.workspace_markdown_count.unwrap_or(0),
        "archiveSizeBytes": bot.archive_size_bytes,
        "zipChecked": bot.zip_checked == Some(true),
        "zipTraversalRejectedCount": bot.zip_traversal_rejected_count.unwrap_or(0),
        "skippedCredentialCount": skipped_credential_count,
        "secretMemoryLabels": secret_memory_labels,
    })
}

// ============================================================================
// Wire input validators matching `native/desktop/preview/live-migration.ts`
// ============================================================================

fn require_bool(val: Option<&Value>) -> Result<bool, &'static str> {
    val.and_then(Value::as_bool).ok_or("invalid_request")
}

fn optional_bool(val: Option<&Value>) -> Result<Option<bool>, &'static str> {
    match val {
        None => Ok(None),
        Some(v) => v.as_bool().map(Some).ok_or("invalid_request"),
    }
}

fn require_non_empty_string(val: Option<&Value>, max_chars: usize) -> Result<String, &'static str> {
    let s = val.and_then(Value::as_str).ok_or("invalid_request")?;
    let trimmed = s.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > max_chars
        || trimmed.contains(['\0', '\r', '\n'])
    {
        return Err("invalid_request");
    }
    Ok(trimmed.to_owned())
}

fn optional_string(val: Option<&Value>, max_chars: usize) -> Result<Option<String>, &'static str> {
    match val {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let s = v.as_str().ok_or("invalid_request")?;
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            if trimmed.chars().count() > max_chars || trimmed.contains(['\0', '\r', '\n']) {
                return Err("invalid_request");
            }
            Ok(Some(trimmed.to_owned()))
        }
    }
}

fn optional_dedupe_key(
    val: Option<&Value>,
    max_chars: usize,
) -> Result<Option<String>, &'static str> {
    match val {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let s = v.as_str().ok_or("invalid_request")?;
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            if trimmed.chars().count() > max_chars || trimmed.contains(['\r', '\n']) {
                return Err("invalid_request");
            }
            Ok(Some(trimmed.to_owned()))
        }
    }
}

fn require_absolute_path(val: Option<&Value>, is_windows: bool) -> Result<String, &'static str> {
    let path = require_non_empty_string(val, MAX_PATH_CHARS)?;
    if !is_absolute_path_str(&path, is_windows) {
        return Err("invalid_request");
    }
    Ok(path)
}

fn optional_absolute_path(
    val: Option<&Value>,
    is_windows: bool,
) -> Result<Option<String>, &'static str> {
    let Some(path) = optional_string(val, MAX_PATH_CHARS)? else {
        return Ok(None);
    };
    if !is_absolute_path_str(&path, is_windows) {
        return Err("invalid_request");
    }
    Ok(Some(path))
}

fn parse_scan_id(val: Option<&Value>, now_ms: u64) -> Result<String, &'static str> {
    match val {
        None => {
            let rand = random_hex(4)?;
            Ok(format!("mig-{now_ms:x}-{rand}"))
        }
        Some(v) => {
            let id = require_non_empty_string(Some(v), 128)?;
            if !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
            {
                return Err("invalid_request");
            }
            Ok(id)
        }
    }
}

#[allow(dead_code)]
fn _keep_cache_status_used(_: MigrationCacheStatus) {}
