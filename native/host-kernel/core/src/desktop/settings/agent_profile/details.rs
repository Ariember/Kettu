//! Read-only agent configuration location checks (`agentDetails`) and
//! DeepSeek Harness profile/plugin diagnostics (`agentPage` with `op: "dsh"`).
//!
//! Mirrors `src/agent-host/agent-details.ts`, `src/agent-host/dsh/plugins.ts`,
//! and `native/desktop/preview/live-settings-agents.ts` without spawning CLIs.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::desktop::agents::catalog::{find_harness, harness_of, is_default_agent};

use super::state::{
    AgentInventory, check_allowed_fields, compact_place, compare_versions, home_dir,
    load_agent_updates, load_agents_state, safe_text, safe_version, validate_agent_id,
};

const DSH_SDK_PROFILE: &str = "sdk";
const DSH_SDK_PRESET_PROFILE: &str = "sdk-preset";
const DSH_PRESET_MIN_VERSION: &str = "0.4.0-rc.1";
const PATCH_FILE: &str = "cordis.patch.yml";
const COMPATIBILITY_FILE: &str = "compatibility.json";
const MAX_PLUGIN_WARNINGS: usize = 32;
const MAX_READ_BYTES: u64 = 1024 * 1024;

const CORE_PROFILE_BUNDLES: &[&str] = &[
    "@deepseek-ai/dsh-base",
    "@deepseek-ai/dsh-sdk-app",
    "@deepseek-ai/dsh-sdk-preset",
    "@deepseek-ai/dsh-web-app",
    "@deepseek-ai/dsh-desktop-host",
    "@deepseek-ai/dsh-headless",
    "@deepseek-ai/dsh-acp-app",
    "@deepseek-ai/dsh-sdk-minimal",
    "@deepseek-ai/dsh-cua-mcp",
];

const BUILTIN_PLUGIN_PREFIXES: &[&str] = &["@deepseek-ai/dsh-", "@deepseek-ai/cordis-", "cordis:"];

const PREFERRED_PROFILE_ORDER: &[&str] =
    &["desktop", "web", "sdk", "sdk-preset", "acp", "headless"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PlatformKind {
    Windows,
    MacOs,
    Linux,
}

impl PlatformKind {
    pub(super) fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Linux
        }
    }
}

struct ConfigLocation {
    id: &'static str,
    candidates: Vec<PathBuf>,
    env: Option<&'static str>,
    fallback: Option<PathBuf>,
}

pub(super) fn handle_agent_details(
    profile: &Path,
    raw: &Value,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let env_lookup = |name: &str| std::env::var(name).ok();
    let home = home_dir().unwrap_or_default();
    handle_agent_details_with_env(
        profile,
        raw,
        data,
        &home,
        PlatformKind::current(),
        &env_lookup,
    )
}

pub(super) fn handle_agent_details_with_env(
    profile: &Path,
    raw: &Value,
    data: &Map<String, Value>,
    home: &Path,
    platform: PlatformKind,
    get_env: &dyn Fn(&str) -> Option<String>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let agent_id = validate_agent_id(data.get("agentId"))?;
    check_allowed_fields(data, &["action", "agentId"])?;

    let inventory = AgentInventory::load(raw)?;
    let harness_id = harness_of(agent_id);
    if find_harness(harness_id).is_none() {
        return Err("invalid_request");
    }
    if !is_default_agent(agent_id) && !inventory.registered.contains_key(agent_id) {
        return Err("invalid_request");
    }

    let chosen = inventory.chosen_folder(agent_id);
    let dsh_profile = if harness_id == "deepseek" {
        let version = cached_dsh_version(profile, agent_id);
        Some(dsh_profile_for_version(version.as_deref()))
    } else {
        None
    };

    let locations = config_locations(harness_id, get_env, home, platform, chosen, dsh_profile);
    let home_opt = (!home.as_os_str().is_empty()).then_some(home);
    let mut config = Vec::with_capacity(locations.len());

    for loc in locations {
        let want_dir = loc.id == "folder";
        let mut found: Option<PathBuf> = None;
        for cand in &loc.candidates {
            if let Ok(meta) = fs::metadata(cand)
                && ((want_dir && meta.is_dir()) || (!want_dir && meta.is_file()))
            {
                found = Some(cand.clone());
                break;
            }
        }
        let exists = found.is_some();
        let resolved = found
            .or(loc.fallback)
            .or_else(|| loc.candidates.into_iter().next())
            .unwrap_or_default();
        let raw_path = resolved.to_string_lossy();
        let label = safe_text(&compact_place(&raw_path, home_opt), 160)
            .unwrap_or_else(|| loc.id.to_owned());
        let env_var = loc.env.and_then(|name| safe_text(name, 64));
        config.push(json!({
            "id": loc.id,
            "label": label,
            "exists": exists,
            "envVar": env_var,
        }));
    }

    Ok((
        json!({
            "agentId": agent_id,
            "config": config,
        }),
        None,
    ))
}

pub(super) fn handle_dsh_diagnostics(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    agent_id: &str,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    check_allowed_fields(data, &["action", "agentId", "op"])?;
    if agent_id != "deepseek" {
        return Err("invalid_request");
    }

    let inventory = AgentInventory::load(raw)?;
    let chosen = inventory.chosen_folder("deepseek");
    let home = home_dir().unwrap_or_default();
    let env_lookup = |name: &str| std::env::var(name).ok();
    let dsh_home = resolve_dsh_home(chosen, &env_lookup, &home);
    let version = cached_dsh_version(profile, "deepseek");
    let locale = snapshot
        .pointer("/general/language")
        .and_then(Value::as_str)
        .unwrap_or("en");

    let diagnostics = scan_dsh_diagnostics(&dsh_home, version.as_deref(), locale);
    Ok((
        json!({
            "agentId": "deepseek",
            "diagnostics": diagnostics,
        }),
        None,
    ))
}

pub(super) fn dsh_profile_for_version(version: Option<&str>) -> &'static str {
    match version {
        Some(v) if compare_versions(v, DSH_PRESET_MIN_VERSION).is_ge() => DSH_SDK_PRESET_PROFILE,
        _ => DSH_SDK_PROFILE,
    }
}

fn cached_dsh_version(profile: &Path, agent_id: &str) -> Option<String> {
    if let Ok(agents) = load_agents_state(profile)
        && let Some(ver) = agents.get(agent_id).and_then(|r| r.version.clone())
    {
        return Some(ver);
    }
    if let Ok(updates) = load_agent_updates(profile)
        && let Some(rec) = updates.get("deepseek")
        && let Some(ver) = rec.cli_version.clone().or_else(|| rec.ran.clone())
    {
        return Some(ver);
    }
    read_installed_dsh_package_version(profile)
}

fn read_installed_dsh_package_version(profile: &Path) -> Option<String> {
    let mut best: Option<String> = None;
    for dir_name in ["harnesses", "adapters"] {
        let base = profile.join(dir_name).join("deepseek");
        let Ok(entries) = fs::read_dir(&base) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with(".partial-") {
                continue;
            }
            let installed = entry.path().join("installed.json");
            let Some(doc) = read_bounded_json(&installed) else {
                continue;
            };
            let Some(ver) = doc
                .get("version")
                .and_then(Value::as_str)
                .and_then(safe_version)
            else {
                continue;
            };
            if best
                .as_deref()
                .is_none_or(|cur| compare_versions(&ver, cur).is_gt())
            {
                best = Some(ver);
            }
        }
    }
    best
}

fn resolve_dsh_home(
    chosen: Option<&str>,
    get_env: &dyn Fn(&str) -> Option<String>,
    home: &Path,
) -> PathBuf {
    if let Some(dir) = chosen.map(str::trim).filter(|s| !s.is_empty()) {
        return resolve_against_home(home, dir);
    }
    if let Some(val) = get_env("DSH_HOME")
        && !val.trim().is_empty()
    {
        return resolve_against_home(home, val.trim());
    }
    home.join(".dsh")
}

fn resolve_against_home(home: &Path, value: &str) -> PathBuf {
    let candidate = Path::new(value);
    if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        home.join(candidate)
    }
}

fn config_locations(
    harness_id: &str,
    get_env: &dyn Fn(&str) -> Option<String>,
    home: &Path,
    platform: PlatformKind,
    chosen: Option<&str>,
    dsh_profile: Option<&str>,
) -> Vec<ConfigLocation> {
    let variable = |name: &str| -> Option<PathBuf> {
        let raw = get_env(name)?;
        let trimmed = raw.trim();
        (!trimmed.is_empty()).then(|| resolve_against_home(home, trimmed))
    };
    let chosen_path = chosen
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| resolve_against_home(home, s));

    let layout = |folder: PathBuf,
                  env: Option<&'static str>,
                  settings: ConfigLocation,
                  instructions: &str|
     -> Vec<ConfigLocation> {
        let is_chosen = chosen_path.as_ref().is_some_and(|c| c == &folder);
        let folder_loc = ConfigLocation {
            id: "folder",
            candidates: vec![folder.clone()],
            env: if is_chosen { None } else { env },
            fallback: None,
        };
        let instr_loc = ConfigLocation {
            id: "instructions",
            candidates: vec![folder.join(instructions)],
            env: None,
            fallback: None,
        };
        vec![folder_loc, settings, instr_loc]
    };

    match harness_id {
        "claude-code" => {
            let env_dir = variable("CLAUDE_CONFIG_DIR");
            let moved = chosen_path.clone().or(env_dir.clone());
            let folder = moved.clone().unwrap_or_else(|| home.join(".claude"));
            let settings = ConfigLocation {
                id: "settings",
                candidates: vec![folder.join("settings.json")],
                env: None,
                fallback: None,
            };
            layout(
                folder,
                moved.map(|_| "CLAUDE_CONFIG_DIR"),
                settings,
                "CLAUDE.md",
            )
        }
        "codex" => {
            let env_dir = variable("CODEX_HOME");
            let moved = chosen_path.clone().or(env_dir);
            let folder = moved.clone().unwrap_or_else(|| home.join(".codex"));
            let settings = ConfigLocation {
                id: "settings",
                candidates: vec![folder.join("config.toml")],
                env: None,
                fallback: None,
            };
            layout(folder, moved.map(|_| "CODEX_HOME"), settings, "AGENTS.md")
        }
        "deepseek" => {
            let moved = chosen_path.clone().or_else(|| variable("DSH_HOME"));
            let folder = moved.clone().unwrap_or_else(|| home.join(".dsh"));
            let agents_dir = variable("DSH_AGENTS_HOME").unwrap_or_else(|| home.join(".agents"));
            let profile = dsh_profile.unwrap_or(DSH_SDK_PROFILE);
            let is_chosen = chosen_path.as_ref().is_some_and(|c| c == &folder);
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: vec![folder.clone()],
                    env: if is_chosen {
                        None
                    } else {
                        moved.map(|_| "DSH_HOME")
                    },
                    fallback: None,
                },
                ConfigLocation {
                    id: "settings",
                    candidates: vec![folder.join("profiles").join(profile).join(PATCH_FILE)],
                    env: None,
                    fallback: None,
                },
                ConfigLocation {
                    id: "instructions",
                    candidates: vec![agents_dir.join("AGENTS.md")],
                    env: None,
                    fallback: None,
                },
            ]
        }
        "opencode" => {
            let xdg = variable("XDG_CONFIG_HOME");
            let folder = xdg
                .clone()
                .unwrap_or_else(|| home.join(".config"))
                .join("opencode");
            let file = variable("OPENCODE_CONFIG");
            let settings = match file {
                Some(path) => ConfigLocation {
                    id: "settings",
                    candidates: vec![path],
                    env: Some("OPENCODE_CONFIG"),
                    fallback: None,
                },
                None => ConfigLocation {
                    id: "settings",
                    candidates: vec![folder.join("opencode.json"), folder.join("opencode.jsonc")],
                    env: None,
                    fallback: None,
                },
            };
            layout(
                folder,
                xdg.map(|_| "XDG_CONFIG_HOME"),
                settings,
                "AGENTS.md",
            )
        }
        "pi" => {
            let moved = chosen_path
                .clone()
                .or_else(|| variable("PI_CODING_AGENT_DIR"));
            let folder = moved
                .clone()
                .unwrap_or_else(|| home.join(".pi").join("agent"));
            let is_chosen = chosen_path.is_some();
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: vec![folder.clone()],
                    env: if is_chosen {
                        None
                    } else {
                        moved.map(|_| "PI_CODING_AGENT_DIR")
                    },
                    fallback: None,
                },
                ConfigLocation {
                    id: "settings",
                    candidates: vec![folder.join("settings.json")],
                    env: None,
                    fallback: None,
                },
                ConfigLocation {
                    id: "instructions",
                    candidates: vec![
                        folder.join("AGENTS.override.md"),
                        folder.join("AGENTS.md"),
                        folder.join("CLAUDE.md"),
                    ],
                    env: None,
                    fallback: Some(folder.join("AGENTS.md")),
                },
            ]
        }
        "auggie" => {
            let folder = home.join(".augment");
            let settings = ConfigLocation {
                id: "settings",
                candidates: vec![folder.join("settings.json")],
                env: None,
                fallback: None,
            };
            layout(folder, None, settings, "APPEND_SYSTEM.md")
        }
        "codebuddy" => {
            let moved = chosen_path
                .clone()
                .or_else(|| variable("CODEBUDDY_CONFIG_DIR"));
            let folder = moved.clone().unwrap_or_else(|| home.join(".codebuddy"));
            let settings = ConfigLocation {
                id: "settings",
                candidates: vec![folder.join("settings.json")],
                env: None,
                fallback: None,
            };
            layout(
                folder,
                moved.map(|_| "CODEBUDDY_CONFIG_DIR"),
                settings,
                "CODEBUDDY.md",
            )
        }
        "dimcode" => {
            let moved = variable("DIMCODE_HOME");
            let folder = moved
                .clone()
                .unwrap_or_else(|| home.join(".dimcode").join("v2"));
            vec![ConfigLocation {
                id: "folder",
                candidates: vec![folder],
                env: moved.map(|_| "DIMCODE_HOME"),
                fallback: None,
            }]
        }
        "dirac" => {
            let moved = variable("DIRAC_DIR");
            let folder = moved
                .clone()
                .unwrap_or_else(|| home.join(".dirac").join("data"));
            vec![ConfigLocation {
                id: "folder",
                candidates: vec![folder],
                env: moved.map(|_| "DIRAC_DIR"),
                fallback: None,
            }]
        }
        "glm" => {
            let xdg = variable("XDG_CONFIG_HOME");
            let folder = xdg
                .clone()
                .unwrap_or_else(|| home.join(".config"))
                .join("glm-acp-agent");
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: vec![folder.clone()],
                    env: xdg.map(|_| "XDG_CONFIG_HOME"),
                    fallback: None,
                },
                ConfigLocation {
                    id: "settings",
                    candidates: vec![folder.join("credentials.json")],
                    env: None,
                    fallback: None,
                },
            ]
        }
        "zcode" => {
            let moved = chosen_path
                .clone()
                .or_else(|| variable("ZCODE_DATA_BASE_DIR"));
            let base = moved.clone().unwrap_or_else(|| home.to_path_buf());
            let folder = base.join(".zcode");
            let is_chosen = chosen_path.as_ref().is_some_and(|c| c == &base);
            let provider_cfg = variable("ZCODE_PERSONAL_PROVIDER_CONFIG_FILE");
            let mut settings_cands = Vec::new();
            if let Some(p) = provider_cfg.clone() {
                settings_cands.push(p);
            }
            settings_cands.push(folder.join("v2").join("provider_config.json"));
            settings_cands.push(folder.join("cli").join("config.json"));
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: vec![folder.clone()],
                    env: if is_chosen {
                        None
                    } else {
                        moved.map(|_| "ZCODE_DATA_BASE_DIR")
                    },
                    fallback: None,
                },
                ConfigLocation {
                    id: "settings",
                    candidates: settings_cands,
                    env: provider_cfg.map(|_| "ZCODE_PERSONAL_PROVIDER_CONFIG_FILE"),
                    fallback: None,
                },
                ConfigLocation {
                    id: "instructions",
                    candidates: vec![folder.join("AGENTS.md")],
                    env: None,
                    fallback: None,
                },
            ]
        }
        "nova" => {
            let folder = home.join(".nova");
            let legacy = home.join(".compass");
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: vec![folder.clone(), legacy.clone()],
                    env: None,
                    fallback: None,
                },
                ConfigLocation {
                    id: "settings",
                    candidates: vec![folder.join("config.json"), legacy.join("config.json")],
                    env: None,
                    fallback: None,
                },
                ConfigLocation {
                    id: "instructions",
                    candidates: vec![
                        folder.join("AGENTS.md"),
                        folder.join("NOVA.md"),
                        legacy.join("AGENTS.md"),
                        legacy.join("NOVA.md"),
                    ],
                    env: None,
                    fallback: Some(folder.join("AGENTS.md")),
                },
            ]
        }
        "qoder" => {
            let moved = variable("QODER_CONFIG_DIR");
            let folder = moved.clone().unwrap_or_else(|| home.join(".qoder"));
            let settings = ConfigLocation {
                id: "settings",
                candidates: vec![folder.join("settings.json")],
                env: None,
                fallback: None,
            };
            layout(
                folder,
                moved.map(|_| "QODER_CONFIG_DIR"),
                settings,
                "AGENTS.md",
            )
        }
        "qoder-cn" => {
            let moved = variable("QODERCN_CONFIG_DIR");
            let folder = moved.clone().unwrap_or_else(|| home.join(".qoder-cn"));
            let settings = ConfigLocation {
                id: "settings",
                candidates: vec![folder.join("settings.json")],
                env: None,
                fallback: None,
            };
            layout(
                folder,
                moved.map(|_| "QODERCN_CONFIG_DIR"),
                settings,
                "AGENTS.md",
            )
        }
        "sigit" => {
            let moved = variable("SIGIT_CONFIG_DIR");
            let folder = moved
                .clone()
                .unwrap_or_else(|| home.join(".config").join("sigit"));
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: vec![folder.clone()],
                    env: moved.map(|_| "SIGIT_CONFIG_DIR"),
                    fallback: None,
                },
                ConfigLocation {
                    id: "settings",
                    candidates: vec![folder.join("settings.toml")],
                    env: None,
                    fallback: None,
                },
            ]
        }
        "autohand" => {
            let moved = variable("AUTOHAND_HOME");
            let folder = moved.clone().unwrap_or_else(|| home.join(".autohand"));
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: vec![folder.clone()],
                    env: moved.map(|_| "AUTOHAND_HOME"),
                    fallback: None,
                },
                ConfigLocation {
                    id: "settings",
                    candidates: ["config.toml", "config.yaml", "config.yml", "config.json"]
                        .into_iter()
                        .map(|n| folder.join(n))
                        .collect(),
                    env: None,
                    fallback: None,
                },
            ]
        }
        "minimax" => {
            let moved = variable("MINIMAX_DATA_DIR");
            let folder = moved.clone().unwrap_or_else(|| home.join(".minimax"));
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: vec![folder.clone()],
                    env: moved.map(|_| "MINIMAX_DATA_DIR"),
                    fallback: None,
                },
                ConfigLocation {
                    id: "settings",
                    candidates: vec![folder.join("config.yaml")],
                    env: None,
                    fallback: None,
                },
            ]
        }
        "cursor" => {
            let moved = variable("CURSOR_CONFIG_DIR");
            let xdg = if platform == PlatformKind::Linux {
                variable("XDG_CONFIG_HOME")
            } else {
                None
            };
            let folder = moved
                .clone()
                .or_else(|| xdg.as_ref().map(|x| x.join("cursor")))
                .unwrap_or_else(|| home.join(".cursor"));
            let env = if moved.is_some() {
                Some("CURSOR_CONFIG_DIR")
            } else if xdg.is_some() {
                Some("XDG_CONFIG_HOME")
            } else {
                None
            };
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: vec![folder.clone()],
                    env,
                    fallback: None,
                },
                ConfigLocation {
                    id: "settings",
                    candidates: vec![folder.join("cli-config.json")],
                    env: None,
                    fallback: None,
                },
            ]
        }
        "kimi" => {
            let moved = variable("KIMI_CODE_HOME");
            let folder = moved.clone().unwrap_or_else(|| home.join(".kimi-code"));
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: vec![folder.clone()],
                    env: moved.map(|_| "KIMI_CODE_HOME"),
                    fallback: None,
                },
                ConfigLocation {
                    id: "settings",
                    candidates: vec![folder.join("config.toml")],
                    env: None,
                    fallback: None,
                },
            ]
        }
        "amp" => {
            let xdg = variable("XDG_CONFIG_HOME");
            let base = xdg.clone().unwrap_or_else(|| home.join(".config"));
            let folder = base.join("amp");
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: vec![folder.clone()],
                    env: xdg.map(|_| "XDG_CONFIG_HOME"),
                    fallback: None,
                },
                ConfigLocation {
                    id: "settings",
                    candidates: vec![folder.join("settings.json"), folder.join("settings.jsonc")],
                    env: None,
                    fallback: None,
                },
                ConfigLocation {
                    id: "instructions",
                    candidates: vec![folder.join("AGENTS.md"), base.join("AGENTS.md")],
                    env: None,
                    fallback: Some(folder.join("AGENTS.md")),
                },
            ]
        }
        "goose" => {
            let root = get_env("GOOSE_PATH_ROOT")
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty() && Path::new(s).is_absolute())
                .map(PathBuf::from);
            let xdg = (platform != PlatformKind::Windows)
                .then(|| variable("XDG_CONFIG_HOME"))
                .flatten();
            let app_data = (platform == PlatformKind::Windows)
                .then(|| variable("APPDATA"))
                .flatten();
            let (folder, env) = if let Some(r) = root {
                (r.join("config"), Some("GOOSE_PATH_ROOT"))
            } else if platform == PlatformKind::Windows {
                let env = app_data.as_ref().map(|_| "APPDATA");
                let base = app_data.unwrap_or_else(|| home.join("AppData").join("Roaming"));
                (base.join("Block").join("goose").join("config"), env)
            } else {
                let env = xdg.as_ref().map(|_| "XDG_CONFIG_HOME");
                let base = xdg.unwrap_or_else(|| home.join(".config"));
                (base.join("goose"), env)
            };
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: vec![folder.clone()],
                    env,
                    fallback: None,
                },
                ConfigLocation {
                    id: "settings",
                    candidates: vec![folder.join("config.yaml")],
                    env: None,
                    fallback: None,
                },
                ConfigLocation {
                    id: "instructions",
                    candidates: vec![folder.join("AGENTS.md"), folder.join(".goosehints")],
                    env: None,
                    fallback: Some(folder.join("AGENTS.md")),
                },
            ]
        }
        "kilo" => {
            let file = variable("KILO_CONFIG");
            let xdg = variable("XDG_CONFIG_HOME");
            let folder = xdg
                .clone()
                .unwrap_or_else(|| home.join(".config"))
                .join("kilo");
            let settings = match file {
                Some(path) => ConfigLocation {
                    id: "settings",
                    candidates: vec![path],
                    env: Some("KILO_CONFIG"),
                    fallback: None,
                },
                None => ConfigLocation {
                    id: "settings",
                    candidates: vec![folder.join("kilo.jsonc"), folder.join("kilo.json")],
                    env: None,
                    fallback: None,
                },
            };
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: vec![folder.clone()],
                    env: xdg.map(|_| "XDG_CONFIG_HOME"),
                    fallback: None,
                },
                settings,
                ConfigLocation {
                    id: "instructions",
                    candidates: vec![folder.join("AGENTS.md")],
                    env: None,
                    fallback: None,
                },
            ]
        }
        "deveco" => {
            let file = variable("DEVECO_CONFIG");
            let xdg = variable("XDG_CONFIG_HOME");
            let moved = variable("DEVECO_CONFIG_DIR");
            let folder = moved.clone().unwrap_or_else(|| {
                xdg.clone()
                    .unwrap_or_else(|| home.join(".config"))
                    .join("deveco")
            });
            let env = if moved.is_some() {
                Some("DEVECO_CONFIG_DIR")
            } else if xdg.is_some() {
                Some("XDG_CONFIG_HOME")
            } else {
                None
            };
            let settings = match file {
                Some(path) => ConfigLocation {
                    id: "settings",
                    candidates: vec![path],
                    env: Some("DEVECO_CONFIG"),
                    fallback: None,
                },
                None => ConfigLocation {
                    id: "settings",
                    candidates: vec![folder.join("deveco.jsonc"), folder.join("deveco.json")],
                    env: None,
                    fallback: None,
                },
            };
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: vec![folder.clone()],
                    env,
                    fallback: None,
                },
                settings,
                ConfigLocation {
                    id: "instructions",
                    candidates: vec![folder.join("AGENTS.md")],
                    env: None,
                    fallback: None,
                },
            ]
        }
        "gemini" => {
            let env_home = variable("GEMINI_CLI_HOME");
            let folder = env_home
                .clone()
                .unwrap_or_else(|| home.to_path_buf())
                .join(".gemini");
            let settings = ConfigLocation {
                id: "settings",
                candidates: vec![folder.join("settings.json")],
                env: None,
                fallback: None,
            };
            layout(
                folder,
                env_home.map(|_| "GEMINI_CLI_HOME"),
                settings,
                "GEMINI.md",
            )
        }
        "copilot" => {
            let moved = variable("COPILOT_HOME");
            let folder = moved.clone().unwrap_or_else(|| home.join(".copilot"));
            let settings = ConfigLocation {
                id: "settings",
                candidates: vec![folder.join("config.json")],
                env: None,
                fallback: None,
            };
            layout(
                folder,
                moved.map(|_| "COPILOT_HOME"),
                settings,
                "copilot-instructions.md",
            )
        }
        "qwen" => {
            let folder = home.join(".qwen");
            let settings = ConfigLocation {
                id: "settings",
                candidates: vec![folder.join("settings.json")],
                env: None,
                fallback: None,
            };
            layout(folder, None, settings, "QWEN.md")
        }
        "grok" => {
            let moved = variable("GROK_HOME");
            let folder = moved.clone().unwrap_or_else(|| home.join(".grok"));
            let settings = ConfigLocation {
                id: "settings",
                candidates: vec![folder.join("config.toml")],
                env: None,
                fallback: None,
            };
            layout(folder, moved.map(|_| "GROK_HOME"), settings, "AGENTS.md")
        }
        "cline" => {
            let moved = variable("CLINE_DIR");
            let folder = moved.clone().unwrap_or_else(|| home.join(".cline"));
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: vec![folder.clone()],
                    env: moved.map(|_| "CLINE_DIR"),
                    fallback: None,
                },
                ConfigLocation {
                    id: "settings",
                    candidates: vec![
                        folder
                            .join("data")
                            .join("settings")
                            .join("global-settings.json"),
                    ],
                    env: None,
                    fallback: None,
                },
                ConfigLocation {
                    id: "instructions",
                    candidates: vec![home.join(".agents").join("AGENTS.md")],
                    env: None,
                    fallback: None,
                },
            ]
        }
        "droid" => {
            let folder = home.join(".factory");
            let settings = ConfigLocation {
                id: "settings",
                candidates: vec![folder.join("settings.json")],
                env: None,
                fallback: None,
            };
            layout(folder, None, settings, "AGENTS.md")
        }
        "omp" => {
            let folder = home.join(".omp");
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: vec![folder.clone()],
                    env: None,
                    fallback: None,
                },
                ConfigLocation {
                    id: "settings",
                    candidates: vec![
                        folder.join("agent").join("config.yml"),
                        folder.join("config.yml"),
                    ],
                    env: None,
                    fallback: None,
                },
            ]
        }
        "hermes" => {
            let hermes_home = variable("HERMES_HOME");
            let hermes_config_dir = variable("HERMES_CONFIG_DIR");
            let moved = chosen_path
                .clone()
                .or(hermes_home.clone())
                .or(hermes_config_dir.clone());
            let env_name = if chosen_path.is_some() {
                None
            } else if hermes_home.is_some() {
                Some("HERMES_HOME")
            } else if hermes_config_dir.is_some() {
                Some("HERMES_CONFIG_DIR")
            } else {
                None
            };
            let default_folder = home.join(".hermes");
            let win_fallback = (platform == PlatformKind::Windows).then(|| {
                variable("LOCALAPPDATA")
                    .unwrap_or_else(|| home.join("AppData").join("Local"))
                    .join("hermes")
            });
            let folders = if let Some(m) = moved {
                vec![m]
            } else if let Some(wf) = win_fallback.filter(|wf| wf != &default_folder) {
                vec![default_folder, wf]
            } else {
                vec![default_folder]
            };
            let config_file = variable("HERMES_CONFIG");
            let settings_cands = match config_file.clone() {
                Some(file) => vec![file],
                None => folders
                    .iter()
                    .flat_map(|dir| [dir.join("config.yaml"), dir.join("config.yml")])
                    .collect(),
            };
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: folders,
                    env: env_name,
                    fallback: None,
                },
                ConfigLocation {
                    id: "settings",
                    candidates: settings_cands,
                    env: config_file.map(|_| "HERMES_CONFIG"),
                    fallback: None,
                },
            ]
        }
        "muse" => {
            let folder = home.join(".config").join("muse");
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: vec![folder.clone()],
                    env: None,
                    fallback: None,
                },
                ConfigLocation {
                    id: "settings",
                    candidates: vec![folder.join("settings.json")],
                    env: None,
                    fallback: None,
                },
            ]
        }
        "codewhale" => {
            let folder = home.join(".codewhale");
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: vec![folder.clone()],
                    env: None,
                    fallback: None,
                },
                ConfigLocation {
                    id: "settings",
                    candidates: vec![folder.join("settings.toml")],
                    env: None,
                    fallback: None,
                },
            ]
        }
        "antigravity" => {
            let base = chosen_path
                .clone()
                .unwrap_or_else(|| home.to_path_buf())
                .join(".gemini");
            let folder_cand = chosen_path.unwrap_or_else(|| base.join("antigravity-cli"));
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: vec![folder_cand],
                    env: None,
                    fallback: None,
                },
                ConfigLocation {
                    id: "settings",
                    candidates: vec![base.join("antigravity-cli").join("settings.json")],
                    env: None,
                    fallback: None,
                },
                ConfigLocation {
                    id: "instructions",
                    candidates: vec![
                        base.join("config").join("AGENTS.md"),
                        base.join("GEMINI.md"),
                        base.join("AGENTS.md"),
                    ],
                    env: None,
                    fallback: Some(base.join("config").join("AGENTS.md")),
                },
            ]
        }
        "devin" => {
            let folder = home.join(".config").join("devin");
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: vec![folder.clone()],
                    env: None,
                    fallback: None,
                },
                ConfigLocation {
                    id: "settings",
                    candidates: vec![folder.join("config.json")],
                    env: None,
                    fallback: None,
                },
            ]
        }
        "cortex-code" => {
            let moved = variable("SNOWFLAKE_HOME");
            let folder = moved
                .clone()
                .unwrap_or_else(|| home.join(".snowflake"))
                .join("cortex");
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: vec![folder.clone()],
                    env: moved.map(|_| "SNOWFLAKE_HOME"),
                    fallback: None,
                },
                ConfigLocation {
                    id: "settings",
                    candidates: vec![folder.join("settings.json")],
                    env: None,
                    fallback: None,
                },
                ConfigLocation {
                    id: "instructions",
                    candidates: vec![folder.join("AGENTS.md")],
                    env: None,
                    fallback: None,
                },
            ]
        }
        "crow-cli" => {
            let folder = home.join(".agents").join("crow");
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: vec![folder.clone()],
                    env: None,
                    fallback: None,
                },
                ConfigLocation {
                    id: "settings",
                    candidates: vec![folder.join("config.yaml")],
                    env: None,
                    fallback: None,
                },
                ConfigLocation {
                    id: "instructions",
                    candidates: vec![folder.join("prompts").join("system_prompt.jinja2")],
                    env: None,
                    fallback: None,
                },
            ]
        }
        "junie" => {
            let moved = variable("JUNIE_HOME");
            let folder = moved.clone().unwrap_or_else(|| home.join(".junie"));
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: vec![folder.clone()],
                    env: moved.map(|_| "JUNIE_HOME"),
                    fallback: None,
                },
                ConfigLocation {
                    id: "settings",
                    candidates: vec![folder.join("config.json")],
                    env: None,
                    fallback: None,
                },
                ConfigLocation {
                    id: "instructions",
                    candidates: vec![folder.join("AGENTS.md")],
                    env: None,
                    fallback: None,
                },
            ]
        }
        "mistral-vibe" => {
            let moved = variable("VIBE_HOME");
            let folder = moved.clone().unwrap_or_else(|| home.join(".vibe"));
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: vec![folder.clone()],
                    env: moved.map(|_| "VIBE_HOME"),
                    fallback: None,
                },
                ConfigLocation {
                    id: "settings",
                    candidates: vec![folder.join("config.toml")],
                    env: None,
                    fallback: None,
                },
                ConfigLocation {
                    id: "instructions",
                    candidates: vec![folder.join("AGENTS.md")],
                    env: None,
                    fallback: None,
                },
            ]
        }
        "poolside" => {
            let xdg = variable("XDG_CONFIG_HOME");
            let folder = xdg
                .clone()
                .unwrap_or_else(|| home.join(".config"))
                .join("poolside");
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: vec![folder.clone()],
                    env: xdg.map(|_| "XDG_CONFIG_HOME"),
                    fallback: None,
                },
                ConfigLocation {
                    id: "settings",
                    candidates: vec![folder.join("settings.yaml")],
                    env: None,
                    fallback: None,
                },
                ConfigLocation {
                    id: "instructions",
                    candidates: vec![folder.join("AGENTS.md")],
                    env: None,
                    fallback: None,
                },
            ]
        }
        "stakpak" => {
            let folder = home.join(".stakpak");
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: vec![folder.clone()],
                    env: None,
                    fallback: None,
                },
                ConfigLocation {
                    id: "settings",
                    candidates: vec![folder.join("config.toml")],
                    env: None,
                    fallback: None,
                },
            ]
        }
        "vtcode" => {
            let moved = variable("VTCODE_CONFIG");
            let app_data = variable("APPDATA");
            let folder = moved.clone().unwrap_or_else(|| match platform {
                PlatformKind::Windows => app_data
                    .unwrap_or_else(|| home.join("AppData").join("Roaming"))
                    .join("vinhnx")
                    .join("vtcode")
                    .join("config"),
                PlatformKind::MacOs => home
                    .join("Library")
                    .join("Application Support")
                    .join("com.vinhnx.vtcode"),
                PlatformKind::Linux => home.join(".config").join("vtcode"),
            });
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: vec![folder.clone()],
                    env: moved.map(|_| "VTCODE_CONFIG"),
                    fallback: None,
                },
                ConfigLocation {
                    id: "settings",
                    candidates: vec![folder.join("vtcode.toml")],
                    env: None,
                    fallback: None,
                },
                ConfigLocation {
                    id: "instructions",
                    candidates: vec![folder.join("AGENTS.override.md"), folder.join("AGENTS.md")],
                    env: None,
                    fallback: Some(folder.join("AGENTS.md")),
                },
            ]
        }
        "kiro" => {
            let moved = chosen_path.clone().or_else(|| variable("KIRO_HOME"));
            let folder = moved.clone().unwrap_or_else(|| home.join(".kiro"));
            let is_chosen = chosen_path.as_ref().is_some_and(|c| c == &folder);
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: vec![folder.clone()],
                    env: if is_chosen {
                        None
                    } else {
                        moved.map(|_| "KIRO_HOME")
                    },
                    fallback: None,
                },
                ConfigLocation {
                    id: "settings",
                    candidates: vec![folder.join("settings").join("cli.json")],
                    env: None,
                    fallback: None,
                },
                ConfigLocation {
                    id: "instructions",
                    candidates: vec![folder.join("steering").join("AGENTS.md")],
                    env: None,
                    fallback: None,
                },
            ]
        }
        "trae" => {
            let moved = chosen_path.clone().or_else(|| variable("TRAE_HOME"));
            let folder = moved.clone().unwrap_or_else(|| home.join(".trae"));
            let settings = ConfigLocation {
                id: "settings",
                candidates: vec![folder.join("traecli.toml")],
                env: None,
                fallback: None,
            };
            layout(folder, moved.map(|_| "TRAE_HOME"), settings, "AGENTS.md")
        }
        "gitlab-duo" => {
            let xdg = variable("XDG_CONFIG_HOME");
            let app_data = (platform == PlatformKind::Windows)
                .then(|| variable("APPDATA"))
                .flatten();
            let folder = if let Some(ref x) = xdg {
                x.join("gitlab").join("duo")
            } else if platform == PlatformKind::Windows {
                app_data
                    .clone()
                    .unwrap_or_else(|| home.join("AppData").join("Roaming"))
                    .join("GitLab")
                    .join("duo")
            } else {
                home.join(".gitlab").join("duo")
            };
            let env = if xdg.is_some() {
                Some("XDG_CONFIG_HOME")
            } else if app_data.is_some() {
                Some("APPDATA")
            } else {
                None
            };
            vec![
                ConfigLocation {
                    id: "folder",
                    candidates: vec![folder.clone()],
                    env,
                    fallback: None,
                },
                ConfigLocation {
                    id: "settings",
                    candidates: vec![folder.join("settings.json")],
                    env: None,
                    fallback: None,
                },
            ]
        }
        _ => Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// Read-only DeepSeek Harness plugin & profile scanner
// ---------------------------------------------------------------------------

struct PatchEntryRow {
    name: String,
    disabled: bool,
}

struct PackageManifestInfo {
    version: Option<String>,
    title: Option<String>,
    description: Option<String>,
    is_bundle: bool,
    has_client_ui: bool,
}

struct ScannedPlugin {
    name: String,
    version: Option<String>,
    title: Option<String>,
    description: Option<String>,
    status: &'static str,
    has_client_ui: bool,
}

struct OtherProfilePlugin {
    name: String,
    version: Option<String>,
    title: Option<String>,
    description: Option<String>,
    profiles: Vec<String>,
    has_client_ui: bool,
}

struct PluginWarning {
    kind: &'static str,
    plugin: Option<String>,
    message: String,
}

pub(super) fn scan_dsh_diagnostics(dsh_home: &Path, version: Option<&str>, locale: &str) -> Value {
    let profile = dsh_profile_for_version(version);
    let supports_presets = profile == DSH_SDK_PRESET_PROFILE;
    let profiles_root = dsh_home.join("profiles");
    let active_dir = profiles_root.join(profile);
    let profile_exists = active_dir.join("package.json").is_file();

    let mut warnings: Vec<PluginWarning> = Vec::new();
    let (home_rows, home_err) = read_patch_file(&dsh_home.join(PATCH_FILE));
    if let Some(err) = home_err {
        warnings.push(PluginWarning {
            kind: "warning",
            plugin: None,
            message: redact_dsh_message(&format!("Invalid ~/{PATCH_FILE}: {err}"), dsh_home),
        });
    }

    if profile_exists {
        let compat_path = active_dir.join(COMPATIBILITY_FILE);
        if compat_path.exists() && read_bounded_json(&compat_path).is_none() {
            warnings.push(PluginWarning {
                kind: "warning",
                plugin: None,
                message: redact_dsh_message(
                    &format!("{COMPATIBILITY_FILE} could not be read"),
                    dsh_home,
                ),
            });
        }
    }

    let (active_plugins, mut active_warnings) =
        scan_profile_plugins(&active_dir, &home_rows, locale, dsh_home);
    warnings.append(&mut active_warnings);

    let active_names: HashSet<&str> = active_plugins.iter().map(|p| p.name.as_str()).collect();
    let mut other_names: Vec<String> = fs::read_dir(&profiles_root)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let meta = entry.file_type().ok()?;
            if !meta.is_dir() {
                return None;
            }
            let name = entry.file_name().to_str()?.to_owned();
            if name.starts_with('.') || name == profile {
                return None;
            }
            Some(name)
        })
        .collect();
    sort_profile_names(&mut other_names);

    let mut other_map: BTreeMap<String, OtherProfilePlugin> = BTreeMap::new();
    for other_name in &other_names {
        let other_dir = profiles_root.join(other_name);
        let (other_plugins, _) = scan_profile_plugins(&other_dir, &[], locale, dsh_home);
        for plugin in other_plugins {
            if active_names.contains(plugin.name.as_str()) {
                continue;
            }
            match other_map.get_mut(&plugin.name) {
                Some(existing) => {
                    if !existing.profiles.contains(other_name) {
                        existing.profiles.push(other_name.clone());
                    }
                    if existing.version.is_none() {
                        existing.version = plugin.version;
                    }
                    if existing.title.is_none() {
                        existing.title = plugin.title;
                    }
                    if existing.description.is_none() {
                        existing.description = plugin.description;
                    }
                    existing.has_client_ui |= plugin.has_client_ui;
                }
                None => {
                    other_map.insert(
                        plugin.name.clone(),
                        OtherProfilePlugin {
                            name: plugin.name,
                            version: plugin.version,
                            title: plugin.title,
                            description: plugin.description,
                            profiles: vec![other_name.clone()],
                            has_client_ui: plugin.has_client_ui,
                        },
                    );
                }
            }
        }
    }

    // Deduplicate and bound warnings.
    let mut seen_warnings = HashSet::new();
    warnings.retain(|w| {
        seen_warnings.insert(format!(
            "{}|{}|{}",
            w.kind,
            w.plugin.as_deref().unwrap_or(""),
            w.message
        ))
    });
    warnings.truncate(MAX_PLUGIN_WARNINGS);

    let active_wire: Vec<Value> = active_plugins
        .into_iter()
        .map(|p| {
            json!({
                "name": safe_text(&p.name, 160),
                "title": p.title.as_deref().and_then(|s| safe_text(s, 160)),
                "description": p.description.as_deref().and_then(|s| safe_text(s, 400)),
                "version": p.version.as_deref().and_then(|s| safe_text(s, 80)),
                "clientUi": p.has_client_ui,
                "status": p.status,
            })
        })
        .collect();

    let others_wire: Vec<Value> = other_map
        .into_values()
        .map(|p| {
            let profiles: Vec<Value> = p
                .profiles
                .iter()
                .filter_map(|s| safe_text(s, 80).map(Value::String))
                .collect();
            json!({
                "name": safe_text(&p.name, 160),
                "title": p.title.as_deref().and_then(|s| safe_text(s, 160)),
                "description": p.description.as_deref().and_then(|s| safe_text(s, 400)),
                "version": p.version.as_deref().and_then(|s| safe_text(s, 80)),
                "clientUi": p.has_client_ui,
                "profiles": profiles,
            })
        })
        .collect();

    let warnings_wire: Vec<Value> = warnings
        .into_iter()
        .map(|w| {
            json!({
                "kind": w.kind,
                "plugin": w.plugin.as_deref().and_then(|s| safe_text(s, 160)),
                "message": safe_text(&w.message, 480),
            })
        })
        .collect();

    json!({
        "profile": safe_text(profile, 80),
        "supportsPresets": supports_presets,
        "profileExists": profile_exists,
        "active": active_wire,
        "others": others_wire,
        "warnings": warnings_wire,
    })
}

fn scan_profile_plugins(
    profile_dir: &Path,
    home_patch_rows: &[PatchEntryRow],
    locale: &str,
    dsh_home: &Path,
) -> (Vec<ScannedPlugin>, Vec<PluginWarning>) {
    let mut warnings = Vec::new();
    let pkg_path = profile_dir.join("package.json");
    let mut deps: HashMap<String, String> = HashMap::new();
    let mut bundles: Vec<String> = Vec::new();

    if pkg_path.is_file() {
        match read_bounded_json(&pkg_path) {
            Some(val) => {
                if let Some(obj) = val.as_object() {
                    if let Some(raw_deps) = obj.get("dependencies").and_then(Value::as_object) {
                        for (k, v) in raw_deps {
                            if let Some(spec) = v.as_str() {
                                deps.insert(k.clone(), spec.to_owned());
                            }
                        }
                    }
                    if let Some(raw_bundles) = obj
                        .get("dsh")
                        .and_then(|dsh| dsh.pointer("/profile/bundles"))
                        .and_then(Value::as_array)
                    {
                        for item in raw_bundles {
                            if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty())
                            {
                                bundles.push(s.to_owned());
                            }
                        }
                    }
                } else {
                    warnings.push(PluginWarning {
                        kind: "warning",
                        plugin: None,
                        message: redact_dsh_message(
                            "Invalid profile package.json: package.json is not an object",
                            dsh_home,
                        ),
                    });
                }
            }
            None => {
                warnings.push(PluginWarning {
                    kind: "warning",
                    plugin: None,
                    message: redact_dsh_message("Invalid profile package.json", dsh_home),
                });
            }
        }
    }

    let (profile_rows, patch_err) = read_patch_file(&profile_dir.join(PATCH_FILE));
    if let Some(err) = patch_err {
        warnings.push(PluginWarning {
            kind: "warning",
            plugin: None,
            message: redact_dsh_message(&format!("Invalid {PATCH_FILE}: {err}"), dsh_home),
        });
    }

    let active_bundles: HashSet<&str> = bundles.iter().map(String::as_str).collect();
    let mut package_names = BTreeSet::new();
    for dep in deps.keys() {
        if !CORE_PROFILE_BUNDLES.contains(&dep.as_str()) {
            package_names.insert(dep.clone());
        }
    }
    for bundle in &bundles {
        if !CORE_PROFILE_BUNDLES.contains(&bundle.as_str()) {
            package_names.insert(bundle.clone());
        }
    }

    let mut all_patch_rows: Vec<&PatchEntryRow> = Vec::new();
    all_patch_rows.extend(profile_rows.iter());
    all_patch_rows.extend(home_patch_rows.iter());

    let mut plugins: BTreeMap<String, ScannedPlugin> = BTreeMap::new();
    for pkg_name in package_names {
        let info = read_installed_package_info(profile_dir, &pkg_name, locale);
        let spec = deps.get(&pkg_name).cloned();
        let in_bundles = active_bundles.contains(pkg_name.as_str());
        let status = if in_bundles {
            "enabled"
        } else if info.as_ref().is_some_and(|i| i.is_bundle) {
            "disabled"
        } else {
            let matching: Vec<&&PatchEntryRow> = all_patch_rows
                .iter()
                .filter(|r| r.name == pkg_name || package_base_name(&r.name) == pkg_name)
                .collect();
            if !matching.is_empty() {
                if matching.iter().any(|r| !r.disabled) {
                    "enabled"
                } else {
                    "disabled"
                }
            } else {
                "installed"
            }
        };
        plugins.insert(
            pkg_name.clone(),
            ScannedPlugin {
                name: pkg_name,
                version: info.as_ref().and_then(|i| i.version.clone()).or(spec),
                title: info.as_ref().and_then(|i| i.title.clone()),
                description: info.as_ref().and_then(|i| i.description.clone()),
                status,
                has_client_ui: info.as_ref().is_some_and(|i| i.has_client_ui),
            },
        );
    }

    let mut patch_only: BTreeMap<String, (bool, bool)> = BTreeMap::new();
    for row in &all_patch_rows {
        if BUILTIN_PLUGIN_PREFIXES
            .iter()
            .any(|prefix| row.name.starts_with(prefix))
        {
            continue;
        }
        let base = package_base_name(&row.name).to_owned();
        if CORE_PROFILE_BUNDLES.contains(&base.as_str())
            || plugins.contains_key(&base)
            || plugins.contains_key(&row.name)
        {
            continue;
        }
        let state = patch_only.entry(base).or_insert((false, false));
        if row.disabled {
            state.1 = true;
        } else {
            state.0 = true;
        }
    }

    for (name, (enabled, _disabled)) in patch_only {
        let info = read_installed_package_info(profile_dir, &name, locale);
        plugins.insert(
            name.clone(),
            ScannedPlugin {
                name,
                version: info.as_ref().and_then(|i| i.version.clone()),
                title: info.as_ref().and_then(|i| i.title.clone()),
                description: info.as_ref().and_then(|i| i.description.clone()),
                status: if enabled { "enabled" } else { "disabled" },
                has_client_ui: info.as_ref().is_some_and(|i| i.has_client_ui),
            },
        );
    }

    (plugins.into_values().collect(), warnings)
}

fn read_installed_package_info(
    profile_dir: &Path,
    pkg_name: &str,
    locale: &str,
) -> Option<PackageManifestInfo> {
    let mut pkg_dir = profile_dir.join("node_modules");
    for part in pkg_name.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return None;
        }
        pkg_dir.push(part);
    }
    let doc = read_bounded_json(&pkg_dir.join("package.json"))?;
    let pkg = doc.as_object()?;
    let dsh = pkg.get("dsh").and_then(Value::as_object);
    let raw_patch = dsh
        .and_then(|d| d.get("bundle"))
        .and_then(|b| b.get("patch"));
    let is_bundle = match raw_patch {
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(Value::Array(arr)) => arr
            .iter()
            .any(|v| v.as_str().is_some_and(|s| !s.trim().is_empty())),
        _ => false,
    };
    let has_client_export = pkg
        .get("exports")
        .and_then(Value::as_object)
        .is_some_and(|e| e.get("./client").is_some_and(|v| !v.is_null()));
    let has_client_dep = ["dependencies", "peerDependencies"]
        .into_iter()
        .any(|field| {
            pkg.get(field)
                .and_then(Value::as_object)
                .is_some_and(|deps| {
                    deps.keys().any(|dep| {
                        dep.starts_with("@deepseek-ai/dsh-client-ui")
                            || dep.starts_with("@deepseek-ai/dsh-client-modules")
                            || dep.starts_with("@deepseek-ai/dsh-client-slots")
                            || dep.starts_with("@deepseek-ai/dsh-client-connection")
                    })
                })
        });
    let has_client_ui = dsh
        .and_then(|d| d.get("client"))
        .is_some_and(|v| !v.is_null() && v != &Value::Bool(false))
        || has_client_export
        || pkg_name.contains("client-ui")
        || has_client_dep;

    let (loc_title, loc_desc) = read_localized_meta(&pkg_dir, locale);
    let version = pkg
        .get("version")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let description = loc_desc.or_else(|| {
        pkg.get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    });

    Some(PackageManifestInfo {
        version,
        title: loc_title,
        description,
        is_bundle,
        has_client_ui,
    })
}

fn read_localized_meta(pkg_dir: &Path, locale: &str) -> (Option<String>, Option<String>) {
    let order = if locale.to_ascii_lowercase().starts_with("zh") {
        ["zh.json", "en.json"]
    } else {
        ["en.json", "zh.json"]
    };
    for name in order {
        let Some(doc) = read_bounded_json(&pkg_dir.join("locale").join(name)) else {
            continue;
        };
        let Some(meta) = doc.get("meta").and_then(Value::as_object) else {
            continue;
        };
        let title = meta
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let desc = meta
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if title.is_some() || desc.is_some() {
            return (title, desc);
        }
    }
    (None, None)
}

/// Passive line-oriented parser for `cordis.patch.yml` sequence entries (`name`, `disabled`, `insert`).
/// Never evaluates YAML tags such as `!!js`.
fn read_patch_file(path: &Path) -> (Vec<PatchEntryRow>, Option<String>) {
    let Ok(meta) = fs::metadata(path) else {
        return (Vec::new(), None);
    };
    if !meta.is_file() || meta.len() > MAX_READ_BYTES {
        return (Vec::new(), None);
    }
    let Ok(text) = fs::read_to_string(path) else {
        return (Vec::new(), None);
    };
    parse_patch_yaml(&text)
}

fn parse_patch_yaml(text: &str) -> (Vec<PatchEntryRow>, Option<String>) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return (Vec::new(), None);
    }
    let mut rows = Vec::new();
    let mut cur_name: Option<String> = None;
    let mut cur_disabled = false;

    let flush = |name: &mut Option<String>, disabled: &mut bool, out: &mut Vec<PatchEntryRow>| {
        if let Some(n) = name.take() {
            out.push(PatchEntryRow {
                name: n,
                disabled: *disabled,
            });
        }
        *disabled = false;
    };

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let body = if let Some(rest) = line.strip_prefix("- ") {
            flush(&mut cur_name, &mut cur_disabled, &mut rows);
            rest.trim()
        } else if line == "-" {
            flush(&mut cur_name, &mut cur_disabled, &mut rows);
            continue;
        } else {
            line
        };
        if let Some((key, val)) = body.split_once(':') {
            let key = key.trim();
            let val = strip_yaml_scalar(val.trim());
            match key {
                "name" if !val.is_empty() => cur_name = Some(val.to_owned()),
                "disabled" => cur_disabled = val == "true",
                _ => {}
            }
        }
    }
    flush(&mut cur_name, &mut cur_disabled, &mut rows);
    (rows, None)
}

fn strip_yaml_scalar(raw: &str) -> &str {
    let mut s = raw.trim();
    if let Some(idx) = s.find(" #") {
        s = s[..idx].trim_end();
    }
    if (s.starts_with('"') && s.ends_with('"') && s.len() >= 2)
        || (s.starts_with('\'') && s.ends_with('\'') && s.len() >= 2)
    {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

fn package_base_name(name: &str) -> &str {
    if name.starts_with('@') {
        let mut parts = name.splitn(3, '/');
        if let (Some(scope), Some(pkg)) = (parts.next(), parts.next()) {
            let len = scope.len() + 1 + pkg.len();
            return &name[..len];
        }
    }
    name.split('/').next().unwrap_or(name)
}

fn sort_profile_names(names: &mut [String]) {
    names.sort_by(|a, b| {
        let ai = PREFERRED_PROFILE_ORDER.iter().position(|&p| p == a);
        let bi = PREFERRED_PROFILE_ORDER.iter().position(|&p| p == b);
        match (ai, bi) {
            (Some(x), Some(y)) => x.cmp(&y),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a.cmp(b),
        }
    });
}

fn redact_dsh_message(message: &str, dsh_home: &Path) -> String {
    let home_str = dsh_home.to_string_lossy();
    if home_str.is_empty() {
        return message.to_owned();
    }
    message
        .replace(home_str.as_ref(), "~")
        .replace(&home_str.replace('\\', "/"), "~")
}

fn read_bounded_json(path: &Path) -> Option<Value> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_READ_BYTES {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}
