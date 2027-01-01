//! Credential-free `settings.agentsOverview` projection matching
//! `native/desktop/preview/live-settings-agents.ts` and `native/desktop/src/settings_live.rs`.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

use super::cache::{
    CachedLimit, ProfileCache, is_custom_proxy_configured, load_profile_cache,
    project_overview_choices, project_overview_option_choices, project_provider_models, safe_text,
    sanitize_agent_proxy,
};
use super::catalog::{
    CATALOG, HarnessSpec, MAX_PINNED_MODELS, compare_harness_display, find_harness, harness_of,
    is_default_agent, is_start_mode, sort_agent_ids, takes_claude_settings,
    takes_codebuddy_settings,
};
use super::detect::{DetectEnv, Detector, HarnessDetection};
use super::{ParsedSettings, has_legacy_unmigrated_state, parse_settings, registered_agents};

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn limit_level(limit: &CachedLimit) -> &'static str {
    if limit.state == "reached" {
        return "bad";
    }
    let used = limit.used_percent.unwrap_or(0.0).round();
    if used >= 90.0 {
        "bad"
    } else if used >= 70.0 {
        "warn"
    } else {
        "ok"
    }
}

fn to_wire_limit(limit: &CachedLimit) -> Value {
    json!({
        "window": limit.window,
        "label": limit.label,
        "usedPercent": limit.used_percent,
        "level": limit_level(limit),
        "resetsAt": limit.resets_at,
        "observedAt": limit.observed_at,
    })
}

fn pick_primary_limit(limits: &[CachedLimit], now: i64) -> Option<Value> {
    let eligible: Vec<&CachedLimit> = limits
        .iter()
        .filter(|limit| limit.resets_at.is_none_or(|at| at > now))
        .collect();
    if eligible.is_empty() {
        return None;
    }
    let best = eligible.into_iter().max_by(|a, b| {
        let a_reached = (a.state == "reached" && !a.extra_usage) as u8;
        let b_reached = (b.state == "reached" && !b.extra_usage) as u8;
        a_reached
            .cmp(&b_reached)
            .then_with(|| {
                a.used_percent
                    .unwrap_or(-1.0)
                    .partial_cmp(&b.used_percent.unwrap_or(-1.0))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| a.observed_at.cmp(&b.observed_at))
    })?;
    Some(to_wire_limit(best))
}

fn harness_wire_row(
    spec: &HarnessSpec,
    det: &HarnessDetection,
    settings: &ParsedSettings,
    cache: &ProfileCache,
) -> Value {
    let entry = settings.agents.get(spec.id);
    let disabled = settings.disabled_agents.contains(spec.id);
    let cached_agent = cache.agents.get(spec.id);
    let cached_update = cache.updates.get(spec.id);
    let harness_installed =
        det.installed || (spec.is_sdk() && det.cli_found && !det.missing_custom_program);
    let state = if det.installed {
        "unchecked"
    } else {
        "missing"
    };
    let version = det
        .managed_version
        .clone()
        .or_else(|| cached_agent.and_then(|a| a.init_version.clone()))
        .or_else(|| cached_update.and_then(|u| u.ran.clone()));
    let command = spec
        .program_command()
        .and_then(|cmd| cmd.rsplit(['/', '\\']).next())
        .filter(|name| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'+' | b'-'))
        })
        .and_then(|name| safe_text(name, 64));
    let on_path = spec.program_on_path();
    let kettu_installs = (spec.package_name().is_some() && !spec.is_sdk()) || !on_path;
    let kettu_copy = kettu_installs && !det.cli_found && !det.custom_program;
    let managed = det.release_installed || det.package_installed;
    let auto_update = if managed {
        Some(entry.and_then(|e| e.auto_update).unwrap_or(true))
    } else {
        None
    };
    let update_version = cached_update.and_then(|u| {
        u.cli_version
            .clone()
            .or_else(|| u.latest_cli.clone())
            .or_else(|| u.latest_adapter.clone())
    });

    json!({
        "id": spec.id,
        "name": spec.name,
        "state": state,
        "installed": harness_installed,
        "version": version,
        "packageName": spec.package_name(),
        "packageInstalled": det.package_installed,
        "sdk": spec.is_sdk(),
        "command": command,
        "onPath": on_path,
        "customProgram": det.custom_program,
        "canChooseProgram": spec.program_command().is_some(),
        "kettuCopy": kettu_copy,
        "programMethod": Value::Null,
        "hasUnusedProgram": false,
        "missingCustomProgram": det.missing_custom_program,
        "hasFoundProgram": det.has_found_program,
        "canRemoveProgram": false,
        "managed": managed,
        "autoUpdate": auto_update,
        "canInstall": !disabled && !harness_installed,
        "canUpdate": false,
        "canUpdateCli": false,
        "updateVersion": update_version,
        "checked": cached_update.and_then(|u| u.checked_at).is_some(),
        "taskState": Value::Null,
        "taskHasError": false,
        "updating": false,
        "warning": Value::Null,
    })
}

pub(super) fn build_overview(
    profile: &Path,
    settings_val: &Value,
    env: &DetectEnv,
) -> Option<Value> {
    let settings = parse_settings(settings_val).ok()?;
    if settings.invalid_default {
        return None;
    }
    if has_legacy_unmigrated_state(profile, &settings) {
        return None;
    }
    let cache = load_profile_cache(profile).ok()?;

    let mut detector = Detector::new(env);
    let mut detections: HashMap<&'static str, HarnessDetection> = HashMap::new();
    let mut harness_rows: Vec<(&'static str, &'static str, Value)> = Vec::new();
    let mut addable: Vec<Value> = Vec::new();

    for spec in CATALOG {
        let entry = settings.agents.get(spec.id);
        let uninstalled = entry.is_some_and(|e| e.uninstalled);
        let hidden = entry.is_some_and(|e| e.hidden);
        let registered = entry.is_some_and(|e| e.enabled == Some(true));
        let binary_override = entry.and_then(|e| e.binary_path.as_deref());
        let det = detector.detect(spec, binary_override, uninstalled);

        harness_rows.push((
            spec.id,
            spec.name,
            harness_wire_row(spec, &det, &settings, &cache),
        ));

        let harness_installed =
            det.installed || (spec.is_sdk() && det.cli_found && !det.missing_custom_program);
        if !uninstalled && harness_installed && (!registered || spec.multi_agent) {
            let version = det.managed_version.clone().or_else(|| {
                cache
                    .agents
                    .get(spec.id)
                    .and_then(|a| a.init_version.clone())
            });
            addable.push(json!({
                "harnessId": spec.id,
                "harnessName": spec.name,
                "version": version,
                "canUseDefault": !registered || hidden,
                "takesKey": spec.takes_key,
                "providers": spec.supports_model_providers,
                "nativeSources": false,
                "command": spec.cli_command,
                "multiAgent": spec.multi_agent,
                "isolationMinimum": Value::Null,
            }));
        }

        detections.insert(spec.id, det);
    }

    harness_rows.sort_by(|a, b| compare_harness_display(a.1, a.0, b.1, b.0));
    let harnesses: Vec<Value> = harness_rows.into_iter().map(|(_, _, row)| row).collect();

    // Collect all registered non-hidden, non-uninstalled agents (including disabled ones).
    let reg = registered_agents(&settings);
    let mut ids: Vec<String> = reg.keys().cloned().collect();
    sort_agent_ids(&mut ids, &settings.agent_order);

    let now = now_ms();
    let mut agents_out = Vec::with_capacity(ids.len());
    for id in ids {
        let info = &reg[&id];
        let spec = find_harness(info.harness_id)?;
        let det = detections.get(spec.id)?;
        let cached_agent = cache.agents.get(&id);
        let cached_opts = cache.options.get(&id);
        let cached_update = cache.updates.get(spec.id);
        let provider_cfg = cache.providers.get(&id);
        let official_disabled = provider_cfg.is_some_and(|p| p.official_disabled);

        // Validate and sanitize agent proxy and any inherited global proxy; fail closed if invalid.
        let proxy = if !settings.agent_proxies.contains_key(&id)
            && let Some(stored) = settings_val.get("agentNetworks").and_then(|m| m.get(&id))
        {
            crate::desktop::settings::agent_paths::agent_proxy_for_overview(stored).ok()?
        } else {
            sanitize_agent_proxy(settings.agent_proxies.get(&id))?
        };
        let _ = is_custom_proxy_configured(settings_val, settings.agent_proxies.get(&id)).ok()?;

        let disabled = settings.disabled_agents.contains(&id);
        let state = if det.installed {
            "unchecked"
        } else {
            "missing"
        };
        let version = det
            .managed_version
            .clone()
            .or_else(|| cached_agent.and_then(|a| a.init_version.clone()));

        let account = cached_agent.and_then(|a| a.account.as_ref());
        let raw_limits: &[CachedLimit] = if official_disabled {
            &[]
        } else {
            cached_agent.map(|a| a.limits.as_slice()).unwrap_or(&[])
        };
        let observed_max = raw_limits.iter().map(|l| l.observed_at).max().unwrap_or(0);
        let observed_at = if observed_max > 0 {
            Some(observed_max)
        } else {
            None
        };
        let primary_limit = pick_primary_limit(raw_limits, now);
        let wire_limits: Vec<Value> = raw_limits.iter().map(to_wire_limit).collect();

        let mut models = project_overview_choices(&id, cached_opts, "model", official_disabled);
        if spec.supports_model_providers
            && let Some(cfg) = provider_cfg
            && cfg.has_bindings
        {
            let projected = project_provider_models(spec.id, cfg, &cache.provider_records, true);
            let mut seen: HashSet<String> = models
                .iter()
                .filter_map(|m| m.get("id").and_then(Value::as_str).map(ToString::to_string))
                .collect();
            for choice in projected.choices {
                if let Some(cid) = choice.get("id").and_then(Value::as_str)
                    && seen.insert(cid.to_string())
                {
                    models.push(choice);
                }
            }
        }
        let modes = project_overview_choices(&id, cached_opts, "mode", false);
        let mut role_efforts = Map::new();
        role_efforts.insert(
            String::new(),
            Value::Array(project_overview_choices(
                &id,
                cached_opts,
                "thought_level",
                false,
            )),
        );
        if let Some(opts) = cached_opts {
            for model in &models {
                if let Some(model_id) = model.get("id").and_then(Value::as_str)
                    && let Some(level_opt) = opts.levels.get(model_id)
                    && level_opt.category == "thought_level"
                {
                    let choices = project_overview_option_choices(&id, level_opt, "thought_level");
                    if !choices.is_empty() {
                        role_efforts.insert(model_id.to_string(), Value::Array(choices));
                    }
                }
            }
        }

        let pinned_models: Vec<String> = cached_opts.map(|o| o.pinned.clone()).unwrap_or_default();

        let start_mode = settings
            .start_modes
            .get(&id)
            .filter(|m| is_start_mode(&id, m))
            .cloned();

        let (isolation_mode, isolation_shared_config) = if harness_of(&id) == "antigravity" {
            if is_default_agent(&id) {
                (Some("keychain"), Some(false))
            } else {
                (Some("file"), Some(info.shared_config))
            }
        } else {
            (None, None)
        };

        let update_version = cached_update.and_then(|u| {
            u.cli_version
                .clone()
                .or_else(|| u.latest_cli.clone())
                .or_else(|| u.latest_adapter.clone())
        });
        let update_available = update_version.is_some();

        let cli_command = spec.cli_command.map(ToString::to_string);
        let cli_found = if cli_command.is_some() {
            Some(det.cli_found)
        } else {
            None
        };

        let name = safe_text(&info.name, 80).unwrap_or_else(|| id.clone());

        agents_out.push(json!({
            "id": id,
            "name": name,
            "harnessId": spec.id,
            "harnessName": spec.name,
            "isDefault": info.is_default,
            "disabled": disabled,
            "color": info.color,
            "state": state,
            "detail": Value::Null,
            "version": version,
            "accountKind": account.map(|a| a.kind.as_str()).unwrap_or("none"),
            "accountEmail": account.and_then(|a| a.email.as_deref()),
            "accountLabel": account.map(|a| a.label.as_str()),
            "accountTier": account.and_then(|a| a.tier.as_deref()),
            "reportsLimits": cached_agent.is_some_and(|a| a.reports_limits),
            "limitsReason": spec.limits_reason,
            "limitsError": Value::Null,
            "observedAt": observed_at,
            "primaryLimit": primary_limit,
            "limits": wire_limits,
            "exhaustedSecondary": [],
            "apiKeySet": Value::Null,
            "canLogout": false,
            "signedIn": false,
            "credentialExpired": false,
            "canClearCredentials": false,
            "signInMethods": [],
            "googleSignIn": Value::Null,
            "proxy": proxy,
            "proxyAffected": false,
            "sharesSignIn": spec.shares_sign_in,
            "isolationMode": isolation_mode,
            "isolationSharedConfig": isolation_shared_config,
            "takesStartMode": spec.takes_start_mode,
            "takesOptionalPermissionModes": spec.takes_optional_permission_modes,
            "startMode": start_mode,
            "modes": modes,
            "models": models,
            "roleEfforts": Value::Object(role_efforts),
            "pinnedModels": pinned_models,
            "takesAutoCompact": spec.takes_auto_compact,
            "takesClaudeSettings": takes_claude_settings(&id),
            "takesCodebuddySettings": takes_codebuddy_settings(&id),
            "canListSessions": cached_agent.is_some_and(|a| a.can_list_sessions),
            "resetsCount": 0,
            "updateAvailable": update_available,
            "updateVersion": update_version,
            "updateSkipped": cached_update.is_some_and(|u| u.skipped),
            "updateCheckedAt": cached_update.and_then(|u| u.checked_at),
            "cliCommand": cli_command,
            "cliFound": cli_found,
            "cliVersion": Value::Null,
            "cliProblem": Value::Null,
            "cliMinimumVersion": Value::Null,
            "cliCheckable": false,
            "canInstall": !disabled && !det.installed,
            "canUpdate": false,
            "managedUpdateVersion": Value::Null,
            "updateDowngrade": false,
            "taskKind": Value::Null,
            "taskState": Value::Null,
            "taskMethod": Value::Null,
            "taskHasError": false,
            "canBeLightTask": false,
        }));
    }

    Some(json!({
        "agents": agents_out,
        "harnesses": harnesses,
        "addable": addable,
        "idleRelease": Value::Null,
        "environment": Value::Null,
        "proxyHealth": Value::Null,
        "piPermissionModes": settings.pi_permission_modes,
        "maxPinnedModels": MAX_PINNED_MODELS,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static OVERVIEW_TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempProfile {
        path: PathBuf,
    }

    impl TempProfile {
        fn new(label: &str) -> Self {
            let id = OVERVIEW_TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "kettu-agents-overview-test-{}-{}-{}",
                std::process::id(),
                label,
                id
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create temp overview dir");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }

        fn write(&self, rel: &str, body: &str) {
            let full = self.path.join(rel);
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent).expect("create parent dirs");
            }
            std::fs::write(full, body).expect("write test file");
        }
    }

    impl Drop for TempProfile {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn synthetic_env(root: &Path) -> DetectEnv {
        DetectEnv {
            is_windows: cfg!(windows),
            arch: "x86_64".to_string(),
            path_dirs: Vec::new(),
            path_exts: if cfg!(windows) {
                vec![
                    ".COM".to_string(),
                    ".EXE".to_string(),
                    ".BAT".to_string(),
                    ".CMD".to_string(),
                ]
            } else {
                Vec::new()
            },
            user_profile: Some(root.join("user").to_string_lossy().to_string()),
            local_app_data: Some(root.join("local").to_string_lossy().to_string()),
            home: Some(root.join("user").to_string_lossy().to_string()),
            codex_home: None,
            claude_executable: None,
            codex_path: None,
            zcode_executable: None,
            harnesses_dirs: vec![root.join("harnesses")],
        }
    }

    #[test]
    fn projects_custom_provider_models_and_hides_official_when_disabled() {
        let dir = TempProfile::new("provider-models");
        let env = synthetic_env(dir.path());

        dir.write(
            "state/agent-options.json",
            &json!({
                "version": 1,
                "agents": {
                    "codex": {
                        "config": [
                            {
                                "id": "model",
                                "name": "Model",
                                "category": "model",
                                "type": "select",
                                "value": "gpt-6-sol",
                                "choices": [
                                    { "value": "gpt-6-sol", "name": "6 Sol" }
                                ]
                            }
                        ],
                        "remembered": {}
                    }
                }
            })
            .to_string(),
        );
        dir.write(
            "state/providers.json",
            &json!({
                "version": 1,
                "providers": [
                    {
                        "id": "relay",
                        "name": "Relay",
                        "disabled": false,
                        "modelsPicked": true,
                        "endpoints": { "responses": "https://relay.example.test/v1" },
                        "models": [
                            { "id": "api/model", "name": "API model", "enabled": true }
                        ]
                    }
                ]
            })
            .to_string(),
        );
        dir.write(
            "state/agent-providers.json",
            &json!({
                "version": 1,
                "agents": {
                    "codex": {
                        "officialDisabled": true,
                        "bindings": [
                            { "providerId": "stale_gone" },
                            { "providerId": "relay", "mainModel": "api/model" }
                        ]
                    }
                }
            })
            .to_string(),
        );

        let settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "codex": { "enabled": true } }
        });
        let ov = build_overview(dir.path(), &settings, &env).expect("overview succeeds");
        let codex = &ov["agents"][0];
        assert_eq!(
            codex["models"],
            json!([{
                "id": "kettu-provider:relay/api/model",
                "name": "API model",
                "group": "Relay",
                "provider": true
            }])
        );

        // Enabling official again yields both official and provider models without duplicates.
        dir.write(
            "state/agent-providers.json",
            &json!({
                "version": 1,
                "agents": {
                    "codex": {
                        "officialDisabled": false,
                        "bindings": [{ "providerId": "relay", "mainModel": "api/model" }]
                    }
                }
            })
            .to_string(),
        );
        let ov_both = build_overview(dir.path(), &settings, &env).expect("overview both succeeds");
        let models = ov_both["agents"][0]["models"].as_array().unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0]["id"], "gpt-6-sol");
        assert_eq!(models[1]["id"], "kettu-provider:relay/api/model");
    }

    #[test]
    fn rejects_invalid_default_and_malformed_global_proxy_in_overview() {
        let dir = TempProfile::new("reject-bad");
        let env = synthetic_env(dir.path());

        let bad_default = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "general": { "defaultAgent": "external~muse-0123456789ab" },
            "agents": { "codex": { "enabled": true } }
        });
        assert!(build_overview(dir.path(), &bad_default, &env).is_none());

        let bad_global_proxy = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "proxy": {
                "mode": "custom",
                "url": "socks5://user:pass@127.0.0.1:1080",
                "noProxy": ""
            },
            "agents": { "codex": { "enabled": true } }
        });
        assert!(build_overview(dir.path(), &bad_global_proxy, &env).is_none());
    }
}
