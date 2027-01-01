//! Native `agentAutoCompact` and `agentSetAutoCompact` handlers matching
//! `src/shared/auto-compact.ts`, `src/agent-host/auto-compact/`,
//! `src/agent-host/claude/user-settings.ts`, and `native/desktop/preview/live-settings-agents.ts`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::desktop::agents;
use crate::desktop::agents::catalog::harness_of;

use super::super::persist::REQUEST_FAILED;
use super::super::service::read_state_json;
use super::super::{json_i64, utf16_len};
use super::config_files::{
    ConfigFormat, HeldValue, StoredScale, config_write_lock, json_value_at, read_dsh_threshold,
    read_file_key, read_json_object, write_dsh_threshold, write_file_key, write_json_object,
};
use super::{INVALID_REQUEST, UNSUPPORTED_OP, settings_for_agents};

const MAX_MODEL_CHARS: usize = 256;
const MAX_MODEL_NAME_CHARS: usize = 120;
const MAX_OTHER_CHARS: usize = 64;

const TOKEN_STEPS: &[u64] = &[
    100_000, 128_000, 200_000, 256_000, 272_000, 300_000, 400_000, 500_000, 750_000, 1_000_000,
];
const PERCENT_STEPS: &[u64] = &[50, 60, 70, 75, 80, 85, 90, 95];
const RESERVE_STEPS: &[u64] = &[8_000, 16_000, 32_000, 64_000, 100_000];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CompactUnit {
    Window,
    Trigger,
    Percent,
    Reserve,
}

impl CompactUnit {
    fn as_str(self) -> &'static str {
        match self {
            Self::Window => "window",
            Self::Trigger => "trigger",
            Self::Percent => "percent",
            Self::Reserve => "reserve",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CompactSpec {
    pub(super) unit: CompactUnit,
    pub(super) min: i64,
    pub(super) max: i64,
    pub(super) per_model: bool,
    pub(super) per_model_since: Option<&'static str>,
}

struct FileTarget {
    format: ConfigFormat,
    key: &'static [&'static str],
    scale: StoredScale,
}

struct ListedModel {
    id: String,
    name: String,
}

struct AutoCompactRow {
    model: String,
    name: Option<String>,
    held: Option<HeldValue>,
}

/// Process environment snapshot used to locate harness settings files cleanly
/// without spawning external tools; tests inject an isolated home/env.
pub(super) struct ConfigEnv {
    pub(super) home: Option<PathBuf>,
    pub(super) is_windows: bool,
    pub(super) is_macos: bool,
    vars: Vec<(String, String)>,
}

impl ConfigEnv {
    pub(super) fn from_process() -> Self {
        let is_windows = cfg!(windows);
        let is_macos = cfg!(target_os = "macos");
        let home = if is_windows {
            std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        } else {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        let names = [
            "CLAUDE_CONFIG_DIR",
            "CODEX_HOME",
            "DSH_HOME",
            "XDG_CONFIG_HOME",
            "OPENCODE_CONFIG",
            "PI_CODING_AGENT_DIR",
            "CODEBUDDY_CONFIG_DIR",
            "GOOSE_PATH_ROOT",
            "APPDATA",
            "KILO_CONFIG",
            "GEMINI_CLI_HOME",
            "GROK_HOME",
            "KIMI_CODE_HOME",
            "HERMES_HOME",
            "HERMES_CONFIG_DIR",
            "HERMES_CONFIG",
            "LOCALAPPDATA",
            "VIBE_HOME",
            "VTCODE_CONFIG",
        ];
        let mut vars = Vec::new();
        for name in names {
            if let Ok(val) = std::env::var(name)
                && !val.trim().is_empty()
            {
                vars.push((name.to_owned(), val));
            }
        }
        Self {
            home,
            is_windows,
            is_macos,
            vars,
        }
    }

    #[cfg(test)]
    pub(super) fn synthetic(home: PathBuf, vars: Vec<(&str, &str)>) -> Self {
        Self {
            home: Some(home),
            is_windows: cfg!(windows),
            is_macos: cfg!(target_os = "macos"),
            vars: vars
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect(),
        }
    }

    fn var(&self, name: &str) -> Option<&str> {
        self.vars.iter().find_map(|(k, v)| {
            let matches = if self.is_windows {
                k.eq_ignore_ascii_case(name)
            } else {
                k == name
            };
            matches.then_some(v.as_str())
        })
    }

    fn resolve_var_path(&self, home: &Path, name: &str) -> Option<PathBuf> {
        let raw = self.var(name)?.trim();
        if raw.is_empty() {
            return None;
        }
        let p = Path::new(raw);
        if p.is_absolute() {
            Some(p.to_path_buf())
        } else {
            Some(home.join(p))
        }
    }
}

pub(super) fn compact_spec(harness: &str) -> Option<CompactSpec> {
    const TOKENS_MIN: i64 = 10_000;
    const TOKENS_MAX: i64 = 1_000_000;
    const PERCENT_MIN: i64 = 10;
    const PERCENT_MAX: i64 = 100;
    const RESERVE_MIN: i64 = 1_000;
    const RESERVE_MAX: i64 = 500_000;

    match harness {
        "claude-code" => Some(CompactSpec {
            unit: CompactUnit::Window,
            min: 100_000,
            max: 1_000_000,
            per_model: true,
            per_model_since: None,
        }),
        "codebuddy" => Some(CompactSpec {
            unit: CompactUnit::Window,
            min: 100_000,
            max: 1_000_000,
            per_model: false,
            per_model_since: None,
        }),
        "codex" | "droid" | "mistral-vibe" | "vtcode" | "devin" | "crow-cli" | "omp" => {
            Some(CompactSpec {
                unit: CompactUnit::Trigger,
                min: TOKENS_MIN,
                max: TOKENS_MAX,
                per_model: false,
                per_model_since: None,
            })
        }
        "gemini" | "qwen" | "grok" | "hermes" | "goose" | "kilo" | "codewhale" => {
            Some(CompactSpec {
                unit: CompactUnit::Percent,
                min: PERCENT_MIN,
                max: PERCENT_MAX,
                per_model: false,
                per_model_since: None,
            })
        }
        "kimi" => Some(CompactSpec {
            unit: CompactUnit::Percent,
            min: 50,
            max: 99,
            per_model: false,
            per_model_since: None,
        }),
        "deepseek" => Some(CompactSpec {
            unit: CompactUnit::Percent,
            min: 20,
            max: 100,
            per_model: false,
            per_model_since: None,
        }),
        "opencode" => Some(CompactSpec {
            unit: CompactUnit::Reserve,
            min: RESERVE_MIN,
            max: RESERVE_MAX,
            per_model: false,
            per_model_since: None,
        }),
        "pi" => Some(CompactSpec {
            unit: CompactUnit::Reserve,
            min: RESERVE_MIN,
            max: RESERVE_MAX,
            per_model: true,
            per_model_since: Some("0.86.0"),
        }),
        _ => None,
    }
}

fn file_target(harness: &str) -> Option<FileTarget> {
    match harness {
        "codebuddy" => Some(FileTarget {
            format: ConfigFormat::Json,
            key: &["autoCompactWindow"],
            scale: StoredScale::Raw,
        }),
        "codex" => Some(FileTarget {
            format: ConfigFormat::Toml,
            key: &["model_auto_compact_token_limit"],
            scale: StoredScale::Raw,
        }),
        "droid" => Some(FileTarget {
            format: ConfigFormat::Json,
            key: &["compactionTokenLimit"],
            scale: StoredScale::Raw,
        }),
        "mistral-vibe" => Some(FileTarget {
            format: ConfigFormat::Toml,
            key: &["auto_compact_threshold"],
            scale: StoredScale::Raw,
        }),
        "vtcode" => Some(FileTarget {
            format: ConfigFormat::Toml,
            key: &["agent", "harness", "auto_compaction_threshold_tokens"],
            scale: StoredScale::Raw,
        }),
        "devin" => Some(FileTarget {
            format: ConfigFormat::Json,
            key: &["agent", "compaction_threshold_tokens"],
            scale: StoredScale::Raw,
        }),
        "crow-cli" => Some(FileTarget {
            format: ConfigFormat::Yaml,
            key: &["MAX_COMPACT_TOKENS"],
            scale: StoredScale::Raw,
        }),
        "omp" => Some(FileTarget {
            format: ConfigFormat::Yaml,
            key: &["compaction", "thresholdTokens"],
            scale: StoredScale::Raw,
        }),
        "gemini" => Some(FileTarget {
            format: ConfigFormat::Json,
            key: &["model", "compressionThreshold"],
            scale: StoredScale::Fraction,
        }),
        "qwen" => Some(FileTarget {
            format: ConfigFormat::Json,
            key: &["context", "autoCompactThreshold"],
            scale: StoredScale::Fraction,
        }),
        "kimi" => Some(FileTarget {
            format: ConfigFormat::Toml,
            key: &["loop_control", "compaction_trigger_ratio"],
            scale: StoredScale::Fraction,
        }),
        "grok" => Some(FileTarget {
            format: ConfigFormat::Toml,
            key: &["session", "auto_compact_threshold_percent"],
            scale: StoredScale::Raw,
        }),
        "hermes" => Some(FileTarget {
            format: ConfigFormat::Yaml,
            key: &["compression", "threshold"],
            scale: StoredScale::Fraction,
        }),
        "goose" => Some(FileTarget {
            format: ConfigFormat::Yaml,
            key: &["GOOSE_AUTO_COMPACT_THRESHOLD"],
            scale: StoredScale::Fraction,
        }),
        "kilo" => Some(FileTarget {
            format: ConfigFormat::Json,
            key: &["compaction", "threshold_percent"],
            scale: StoredScale::Raw,
        }),
        "codewhale" => Some(FileTarget {
            format: ConfigFormat::Toml,
            key: &["auto_compact_threshold_percent"],
            scale: StoredScale::Raw,
        }),
        "opencode" => Some(FileTarget {
            format: ConfigFormat::Json,
            key: &["compaction", "buffer"],
            scale: StoredScale::Raw,
        }),
        "pi" => Some(FileTarget {
            format: ConfigFormat::Json,
            key: &["compaction", "reserveTokens"],
            scale: StoredScale::Raw,
        }),
        _ => None,
    }
}

fn compact_steps(spec: CompactSpec) -> Vec<u64> {
    let base = match spec.unit {
        CompactUnit::Percent => PERCENT_STEPS,
        CompactUnit::Reserve => RESERVE_STEPS,
        CompactUnit::Window | CompactUnit::Trigger => TOKEN_STEPS,
    };
    let min = spec.min.max(0) as u64;
    let max = spec.max.max(0) as u64;
    base.iter()
        .copied()
        .filter(|&v| v >= min && v <= max)
        .collect()
}

fn safe_wire_text(raw: &str, max_chars: usize) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    let truncated: String = trimmed.chars().take(max_chars).collect();
    Some(truncated)
}

fn split_held_for_wire(held: Option<&HeldValue>) -> (Option<u64>, Option<String>) {
    match held {
        None => (None, None),
        Some(HeldValue::Number(v)) => {
            if v.is_finite() {
                let rounded = v.round();
                if rounded >= 0.0 && rounded <= u64::MAX as f64 {
                    return (Some(rounded as u64), None);
                }
            }
            (None, None)
        }
        Some(HeldValue::Other(text)) => (None, safe_wire_text(text, MAX_OTHER_CHARS)),
    }
}

fn project_wire(
    agent_id: &str,
    spec: CompactSpec,
    all: Option<HeldValue>,
    models: Option<Vec<AutoCompactRow>>,
) -> Value {
    let (all_val, all_other) = split_held_for_wire(all.as_ref());
    let wire_models = models.map(|rows| {
        Value::Array(
            rows.into_iter()
                .filter_map(|row| {
                    let model = safe_wire_text(&row.model, MAX_MODEL_CHARS)?;
                    let name = row
                        .name
                        .as_deref()
                        .and_then(|n| safe_wire_text(n, MAX_MODEL_NAME_CHARS));
                    let (value, other) = split_held_for_wire(row.held.as_ref());
                    Some(json!({
                        "model": model,
                        "name": name,
                        "value": value,
                        "other": other,
                    }))
                })
                .collect(),
        )
    });

    json!({
        "agentId": agent_id,
        "status": "ready",
        "unit": spec.unit.as_str(),
        "min": spec.min.max(0) as u64,
        "max": spec.max.max(0) as u64,
        "steps": compact_steps(spec),
        "all": all_val,
        "allOther": all_other,
        "models": wire_models,
    })
}

fn resolve_settings_candidates(
    harness: &str,
    chosen: Option<&Path>,
    env: &ConfigEnv,
) -> Result<Vec<PathBuf>, &'static str> {
    let home = env.home.as_deref().ok_or(REQUEST_FAILED)?;
    let candidates = match harness {
        "claude-code" => {
            let folder = chosen
                .map(Path::to_path_buf)
                .or_else(|| env.resolve_var_path(home, "CLAUDE_CONFIG_DIR"))
                .unwrap_or_else(|| home.join(".claude"));
            vec![folder.join("settings.json")]
        }
        "codex" => {
            let folder = chosen
                .map(Path::to_path_buf)
                .or_else(|| env.resolve_var_path(home, "CODEX_HOME"))
                .unwrap_or_else(|| home.join(".codex"));
            vec![folder.join("config.toml")]
        }
        "deepseek" => {
            let folder = chosen
                .map(Path::to_path_buf)
                .or_else(|| env.resolve_var_path(home, "DSH_HOME"))
                .unwrap_or_else(|| home.join(".dsh"));
            vec![folder.join("profiles").join("sdk").join("cordis.patch.yml")]
        }
        "opencode" => {
            if let Some(file) = env.resolve_var_path(home, "OPENCODE_CONFIG") {
                vec![file]
            } else {
                let xdg = env
                    .resolve_var_path(home, "XDG_CONFIG_HOME")
                    .unwrap_or_else(|| home.join(".config"));
                let folder = xdg.join("opencode");
                vec![folder.join("opencode.json"), folder.join("opencode.jsonc")]
            }
        }
        "pi" => {
            let folder = chosen
                .map(Path::to_path_buf)
                .or_else(|| env.resolve_var_path(home, "PI_CODING_AGENT_DIR"))
                .unwrap_or_else(|| home.join(".pi").join("agent"));
            vec![folder.join("settings.json")]
        }
        "codebuddy" => {
            let folder = chosen
                .map(Path::to_path_buf)
                .or_else(|| env.resolve_var_path(home, "CODEBUDDY_CONFIG_DIR"))
                .unwrap_or_else(|| home.join(".codebuddy"));
            vec![folder.join("settings.json")]
        }
        "droid" => vec![home.join(".factory").join("settings.json")],
        "mistral-vibe" => {
            let folder = env
                .resolve_var_path(home, "VIBE_HOME")
                .unwrap_or_else(|| home.join(".vibe"));
            vec![folder.join("config.toml")]
        }
        "vtcode" => {
            let folder = env
                .resolve_var_path(home, "VTCODE_CONFIG")
                .unwrap_or_else(|| {
                    if env.is_windows {
                        let app_data = env
                            .resolve_var_path(home, "APPDATA")
                            .unwrap_or_else(|| home.join("AppData").join("Roaming"));
                        app_data.join("vinhnx").join("vtcode").join("config")
                    } else if env.is_macos {
                        home.join("Library")
                            .join("Application Support")
                            .join("com.vinhnx.vtcode")
                    } else {
                        home.join(".config").join("vtcode")
                    }
                });
            vec![folder.join("vtcode.toml")]
        }
        "devin" => vec![home.join(".config").join("devin").join("config.json")],
        "crow-cli" => vec![home.join(".agents").join("crow").join("config.yaml")],
        "omp" => {
            let folder = home.join(".omp");
            vec![
                folder.join("agent").join("config.yml"),
                folder.join("config.yml"),
            ]
        }
        "gemini" => {
            let base = env
                .resolve_var_path(home, "GEMINI_CLI_HOME")
                .unwrap_or_else(|| home.to_path_buf());
            vec![base.join(".gemini").join("settings.json")]
        }
        "qwen" => vec![home.join(".qwen").join("settings.json")],
        "kimi" => {
            let folder = env
                .resolve_var_path(home, "KIMI_CODE_HOME")
                .unwrap_or_else(|| home.join(".kimi-code"));
            vec![folder.join("config.toml")]
        }
        "grok" => {
            let folder = env
                .resolve_var_path(home, "GROK_HOME")
                .unwrap_or_else(|| home.join(".grok"));
            vec![folder.join("config.toml")]
        }
        "hermes" => {
            if let Some(file) = env.resolve_var_path(home, "HERMES_CONFIG") {
                vec![file]
            } else {
                let moved = chosen
                    .map(Path::to_path_buf)
                    .or_else(|| env.resolve_var_path(home, "HERMES_HOME"))
                    .or_else(|| env.resolve_var_path(home, "HERMES_CONFIG_DIR"));
                let default_folder = home.join(".hermes");
                let folders = if let Some(dir) = moved {
                    vec![dir]
                } else if env.is_windows {
                    let local_app_data = env
                        .resolve_var_path(home, "LOCALAPPDATA")
                        .unwrap_or_else(|| home.join("AppData").join("Local"));
                    let win_fallback = local_app_data.join("hermes");
                    if win_fallback != default_folder {
                        vec![default_folder, win_fallback]
                    } else {
                        vec![default_folder]
                    }
                } else {
                    vec![default_folder]
                };
                let mut out = Vec::with_capacity(folders.len() * 2);
                for dir in folders {
                    out.push(dir.join("config.yaml"));
                    out.push(dir.join("config.yml"));
                }
                out
            }
        }
        "goose" => {
            let folder = env
                .var("GOOSE_PATH_ROOT")
                .map(str::trim)
                .filter(|s| !s.is_empty() && Path::new(s).is_absolute())
                .map(|root| Path::new(root).join("config"))
                .unwrap_or_else(|| {
                    if env.is_windows {
                        let app_data = env
                            .resolve_var_path(home, "APPDATA")
                            .unwrap_or_else(|| home.join("AppData").join("Roaming"));
                        app_data.join("Block").join("goose").join("config")
                    } else {
                        let xdg = env
                            .resolve_var_path(home, "XDG_CONFIG_HOME")
                            .unwrap_or_else(|| home.join(".config"));
                        xdg.join("goose")
                    }
                });
            vec![folder.join("config.yaml")]
        }
        "kilo" => {
            if let Some(file) = env.resolve_var_path(home, "KILO_CONFIG") {
                vec![file]
            } else {
                let xdg = env
                    .resolve_var_path(home, "XDG_CONFIG_HOME")
                    .unwrap_or_else(|| home.join(".config"));
                let folder = xdg.join("kilo");
                vec![folder.join("kilo.jsonc"), folder.join("kilo.json")]
            }
        }
        "codewhale" => vec![home.join(".codewhale").join("settings.toml")],
        _ => return Err(UNSUPPORTED_OP),
    };
    Ok(candidates)
}

fn resolve_existing_settings_file(
    harness: &str,
    chosen: Option<&Path>,
    env: &ConfigEnv,
) -> Result<PathBuf, &'static str> {
    let candidates = resolve_settings_candidates(harness, chosen, env)?;
    for path in &candidates {
        if path.is_file() {
            return Ok(path.clone());
        }
    }
    candidates.into_iter().next().ok_or(REQUEST_FAILED)
}

// ---------------------------------------------------------------------------
// Claude Code canonical model naming & settings file rules
// ---------------------------------------------------------------------------

pub(super) fn canonical_claude_model(id: &str) -> String {
    let no_ctx = if let Some(rest) = id.strip_suffix(']')
        && let Some(open) = rest.rfind('[')
    {
        &rest[..open]
    } else {
        id
    };
    let no_date = if no_ctx.len() >= 9
        && no_ctx.as_bytes()[no_ctx.len() - 9] == b'-'
        && no_ctx.as_bytes()[no_ctx.len() - 8..]
            .iter()
            .all(u8::is_ascii_digit)
    {
        &no_ctx[..no_ctx.len() - 9]
    } else {
        no_ctx
    };
    no_date.to_ascii_lowercase()
}

pub(super) fn is_synthetic_claude_gateway_alias(id: &str) -> bool {
    let c = canonical_claude_model(id.trim());
    for prefix in ["anthropic/magpie-", "mythos-magpie-", "claude-magpie-"] {
        if let Some(rest) = c.strip_prefix(prefix)
            && rest.len() == 10
            && rest.bytes().all(|b| b.is_ascii_digit())
        {
            return true;
        }
    }
    if let Some(rest) = c.strip_prefix("magpie-")
        && rest.len() > 10 + ".anthropic.".len()
        && rest.as_bytes()[..10].iter().all(u8::is_ascii_digit)
        && let Some(tail) = rest[10..].strip_prefix(".anthropic.")
        && !tail.is_empty()
        && !tail.chars().any(char::is_whitespace)
    {
        return true;
    }
    false
}

fn claude_window_of(entry: &Value) -> Option<f64> {
    let val = entry.as_object()?.get("autoCompactWindow")?.as_f64()?;
    (val.is_finite() && val > 0.0).then_some(val)
}

fn cached_listed_models(profile: &Path, agent_id: &str, claude_mode: bool) -> Vec<ListedModel> {
    let Ok(Some(doc)) = read_state_json(profile, "agent-options.json") else {
        return Vec::new();
    };
    let Some(config) = doc
        .get("agents")
        .and_then(|a| a.get(agent_id))
        .and_then(|e| e.get("config"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let Some(option) = config.iter().find(|o| {
        o.get("category").and_then(Value::as_str) == Some("model")
            && o.get("type").and_then(Value::as_str) == Some("select")
    }) else {
        return Vec::new();
    };
    let Some(choices) = option.get("choices").and_then(Value::as_array) else {
        return Vec::new();
    };

    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for choice in choices {
        let Some(obj) = choice.as_object() else {
            continue;
        };
        if obj
            .get("shownAs")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
        {
            continue;
        }
        let Some(name) = obj.get("name").and_then(Value::as_str) else {
            continue;
        };
        if claude_mode {
            let Some(model_id) = obj.get("modelId").and_then(Value::as_str) else {
                continue;
            };
            let id = canonical_claude_model(model_id);
            if id.is_empty() || is_synthetic_claude_gateway_alias(&id) || !seen.insert(id.clone()) {
                continue;
            }
            out.push(ListedModel {
                id,
                name: name.to_owned(),
            });
        } else {
            let Some(val) = obj.get("value").and_then(Value::as_str) else {
                continue;
            };
            if val.is_empty() || !seen.insert(val.to_owned()) {
                continue;
            }
            out.push(ListedModel {
                id: val.to_owned(),
                name: name.to_owned(),
            });
        }
    }
    out
}

fn read_claude_auto_compact(
    profile: &Path,
    agent_id: &str,
    file: &Path,
) -> Result<(Option<HeldValue>, Vec<AutoCompactRow>), &'static str> {
    let settings = read_json_object(file, false)?;
    let default_window = claude_window_of(&Value::Object(settings.clone())).map(HeldValue::Number);

    let mut saved: Vec<(String, f64)> = Vec::new();
    let mut seen_saved = HashSet::new();
    if let Some(model_settings) = settings.get("modelSettings").and_then(Value::as_object) {
        for (key, entry) in model_settings {
            let Some(win) = claude_window_of(entry) else {
                continue;
            };
            let id = canonical_claude_model(key);
            if !id.is_empty()
                && !is_synthetic_claude_gateway_alias(&id)
                && seen_saved.insert(id.clone())
            {
                saved.push((id, win));
            }
        }
    }

    let listed = cached_listed_models(profile, agent_id, true);
    let mut rows = Vec::with_capacity(listed.len() + saved.len());
    for model in &listed {
        let win = saved
            .iter()
            .find(|(id, _)| id == &model.id)
            .map(|(_, w)| HeldValue::Number(*w));
        rows.push(AutoCompactRow {
            model: model.id.clone(),
            name: Some(model.name.clone()),
            held: win,
        });
    }
    for (model_id, win) in saved {
        if !listed.iter().any(|item| item.id == model_id) {
            rows.push(AutoCompactRow {
                model: model_id,
                name: None,
                held: Some(HeldValue::Number(win)),
            });
        }
    }
    Ok((default_window, rows))
}

fn write_claude_auto_compact(
    file: &Path,
    model: Option<&str>,
    value: Option<i64>,
) -> Result<(), &'static str> {
    let _guard = config_write_lock().lock().map_err(|_| REQUEST_FAILED)?;
    let mut settings = read_json_object(file, false)?;
    let changed = match model {
        None => {
            let same = match (settings.get("autoCompactWindow"), value) {
                (None, None) => true,
                (Some(cur), Some(v)) => json_i64(cur) == Some(v),
                _ => false,
            };
            if same {
                false
            } else {
                match value {
                    None => {
                        settings.remove("autoCompactWindow");
                    }
                    Some(v) => {
                        settings.insert("autoCompactWindow".into(), Value::from(v));
                    }
                }
                true
            }
        }
        Some(raw_model) => {
            if let Some(ms) = settings.get("modelSettings")
                && !ms.is_object()
            {
                return Err(REQUEST_FAILED);
            }
            let mut models = settings
                .get("modelSettings")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let id = canonical_claude_model(raw_model);
            let matching_keys: Vec<String> = models
                .keys()
                .filter(|k| canonical_claude_model(k) == id)
                .cloned()
                .collect();

            let mut edited = false;
            match value {
                None => {
                    for key in matching_keys {
                        let Some(entry) = models.get(&key).and_then(Value::as_object) else {
                            continue;
                        };
                        if !entry.contains_key("autoCompactWindow") {
                            continue;
                        }
                        let mut rest = entry.clone();
                        rest.remove("autoCompactWindow");
                        if rest.is_empty() {
                            models.remove(&key);
                        } else {
                            models.insert(key, Value::Object(rest));
                        }
                        edited = true;
                    }
                }
                Some(v) => {
                    let targets = if matching_keys.is_empty() {
                        vec![id]
                    } else {
                        matching_keys
                    };
                    for key in targets {
                        let mut entry = models
                            .get(&key)
                            .and_then(Value::as_object)
                            .cloned()
                            .unwrap_or_default();
                        if entry.get("autoCompactWindow").and_then(Value::as_i64) == Some(v) {
                            continue;
                        }
                        entry.insert("autoCompactWindow".into(), Value::from(v));
                        models.insert(key, Value::Object(entry));
                        edited = true;
                    }
                }
            }
            if edited {
                if models.is_empty() {
                    settings.remove("modelSettings");
                } else {
                    settings.insert("modelSettings".into(), Value::Object(models));
                }
            }
            edited
        }
    };

    if changed {
        write_json_object(file, &settings)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Pi per-model version check and per-model overrides
// ---------------------------------------------------------------------------

fn parse_semver_triple(raw: &str) -> Option<(u64, u64, u64, bool)> {
    let trimmed = raw.trim().trim_start_matches('v');
    let (core, pre) = match trimmed.split_once('-') {
        Some((c, _)) => (c, true),
        None => (trimmed, false),
    };
    let core = core.split('+').next().unwrap_or(core);
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch, pre))
}

fn version_at_least(current: Option<&str>, minimum: &str) -> bool {
    let Some(cur) = current.and_then(parse_semver_triple) else {
        return false;
    };
    let Some(min) = parse_semver_triple(minimum) else {
        return false;
    };
    match (cur.0, cur.1, cur.2).cmp(&(min.0, min.1, min.2)) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => !cur.3 || min.3,
    }
}

fn cached_agent_version(profile: &Path, agent_id: &str) -> Option<String> {
    if let Ok(Some(doc)) = read_state_json(profile, "agents.json")
        && let Some(ver) = doc
            .get("agents")
            .and_then(|a| a.get(agent_id))
            .and_then(|e| e.get("init"))
            .and_then(|i| i.get("version"))
            .and_then(Value::as_str)
    {
        return Some(ver.to_owned());
    }
    let harness = harness_of(agent_id);
    if let Ok(Some(doc)) = read_state_json(profile, "agent-updates.json")
        && let Some(entry) = doc.get("agents").and_then(|a| a.get(harness))
    {
        if let Some(ver) = entry.get("ran").and_then(Value::as_str) {
            return Some(ver.to_owned());
        }
        if let Some(ver) = entry.get("cli").and_then(Value::as_str) {
            return Some(ver.to_owned());
        }
    }
    None
}

fn per_model_enabled(spec: CompactSpec, version: Option<&str>) -> bool {
    if !spec.per_model {
        return false;
    }
    match spec.per_model_since {
        None => true,
        Some(min) => version_at_least(version, min),
    }
}

fn read_pi_model_rows(
    profile: &Path,
    agent_id: &str,
    file: &Path,
) -> Result<Vec<AutoCompactRow>, &'static str> {
    let root = read_json_object(file, true)?;
    let mut saved: Vec<(String, HeldValue)> = Vec::new();
    if let Some(overrides) =
        json_value_at(&root, &["compaction", "modelOverrides"]).and_then(Value::as_object)
    {
        for (model, entry) in overrides {
            if let Some(raw_val) = entry.as_object().and_then(|o| o.get("reserveTokens")) {
                if let Some(n) = raw_val.as_f64().filter(|v| v.is_finite()) {
                    saved.push((model.clone(), HeldValue::Number(n)));
                } else if let Some(s) = raw_val.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    saved.push((model.clone(), HeldValue::Other(s.to_owned())));
                }
            }
        }
    }

    let listed = cached_listed_models(profile, agent_id, false);
    let mut rows = Vec::with_capacity(listed.len() + saved.len());
    for model in &listed {
        let held = saved
            .iter()
            .find(|(m, _)| m == &model.id)
            .map(|(_, h)| h.clone());
        rows.push(AutoCompactRow {
            model: model.id.clone(),
            name: Some(model.name.clone()),
            held,
        });
    }
    for (model_id, held) in saved {
        if !listed.iter().any(|item| item.id == model_id) {
            rows.push(AutoCompactRow {
                model: model_id,
                name: None,
                held: Some(held),
            });
        }
    }
    Ok(rows)
}

// ---------------------------------------------------------------------------
// Registration check + read/write service handlers
// ---------------------------------------------------------------------------

fn resolve_registered_chosen_dir(
    raw: &Value,
    snapshot: &Value,
    agent_id: &str,
) -> Result<Option<PathBuf>, &'static str> {
    let effective = settings_for_agents(raw, snapshot)?;
    let parsed = agents::parse_settings(&effective).map_err(|_| REQUEST_FAILED)?;
    let reg = agents::registered_agents(&parsed);
    let info = reg.get(agent_id).ok_or("not_found")?;
    Ok(info
        .config_dir
        .as_deref()
        .filter(|dir| !dir.contains('\0'))
        .map(PathBuf::from)
        .filter(|p| p.is_absolute()))
}

fn read_auto_compact_wire(
    profile: &Path,
    agent_id: &str,
    harness: &str,
    spec: CompactSpec,
    chosen: Option<&Path>,
    env: &ConfigEnv,
) -> Result<Value, &'static str> {
    let file = resolve_existing_settings_file(harness, chosen, env)?;
    if harness == "claude-code" {
        let (all, rows) = read_claude_auto_compact(profile, agent_id, &file)?;
        return Ok(project_wire(agent_id, spec, all, Some(rows)));
    }
    if harness == "deepseek" {
        let all = read_dsh_threshold(&file)?;
        return Ok(project_wire(agent_id, spec, all, None));
    }
    let target = file_target(harness).ok_or(UNSUPPORTED_OP)?;
    let all = read_file_key(&file, target.format, target.key, target.scale)?;
    let version = cached_agent_version(profile, agent_id);
    let models = if harness == "pi" && per_model_enabled(spec, version.as_deref()) {
        Some(read_pi_model_rows(profile, agent_id, &file)?)
    } else {
        None
    };
    Ok(project_wire(agent_id, spec, all, models))
}

pub(super) fn handle_read(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
    agent_id: &str,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let env = ConfigEnv::from_process();
    handle_read_with_env(profile, raw, snapshot, data, agent_id, &env)
}

pub(super) fn handle_read_with_env(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
    agent_id: &str,
    env: &ConfigEnv,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.len() != 2 {
        return Err("unexpected_field");
    }
    let harness = harness_of(agent_id);
    let Some(spec) = compact_spec(harness) else {
        return Ok((
            json!({
                "agentId": agent_id,
                "status": "unsupported",
            }),
            None,
        ));
    };

    let chosen = resolve_registered_chosen_dir(raw, snapshot, agent_id)?;
    let wire = read_auto_compact_wire(profile, agent_id, harness, spec, chosen.as_deref(), env)?;
    Ok((wire, None))
}

pub(super) fn handle_write(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
    agent_id: &str,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let env = ConfigEnv::from_process();
    handle_write_with_env(profile, raw, snapshot, data, agent_id, &env)
}

pub(super) fn handle_write_with_env(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
    agent_id: &str,
    env: &ConfigEnv,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.len() != 4 || !data.contains_key("model") || !data.contains_key("value") {
        return Err(INVALID_REQUEST);
    }
    let harness = harness_of(agent_id);
    let Some(spec) = compact_spec(harness) else {
        return Err(UNSUPPORTED_OP);
    };

    let model: Option<&str> = match data.get("model") {
        Some(Value::Null) => None,
        Some(Value::String(s)) => {
            if s.is_empty()
                || utf16_len(s) > MAX_MODEL_CHARS
                || s.trim() != s
                || s.chars().any(|c| c.is_whitespace() || c.is_control())
            {
                return Err(INVALID_REQUEST);
            }
            if !spec.per_model {
                return Err(INVALID_REQUEST);
            }
            Some(s.as_str())
        }
        _ => return Err(INVALID_REQUEST),
    };

    let value: Option<i64> = match data.get("value") {
        Some(Value::Null) => None,
        Some(raw_val) => {
            let n = json_i64(raw_val).ok_or(INVALID_REQUEST)?;
            if n < spec.min || n > spec.max {
                return Err(INVALID_REQUEST);
            }
            Some(n)
        }
        None => return Err(INVALID_REQUEST),
    };

    let chosen = resolve_registered_chosen_dir(raw, snapshot, agent_id)?;
    if model.is_some() {
        let version = cached_agent_version(profile, agent_id);
        if !per_model_enabled(spec, version.as_deref()) {
            return Err(INVALID_REQUEST);
        }
    }

    let file = resolve_existing_settings_file(harness, chosen.as_deref(), env)?;
    if harness == "claude-code" {
        write_claude_auto_compact(&file, model, value)?;
    } else if harness == "deepseek" {
        write_dsh_threshold(&file, value)?;
    } else {
        let target = file_target(harness).ok_or(UNSUPPORTED_OP)?;
        if let Some(m) = model {
            // Only `pi` reaches here among file-target harnesses.
            let key = ["compaction", "modelOverrides", m, "reserveTokens"];
            write_file_key(&file, target.format, &key, value, target.scale)?;
        } else {
            write_file_key(&file, target.format, target.key, value, target.scale)?;
        }
    }

    let wire = read_auto_compact_wire(profile, agent_id, harness, spec, chosen.as_deref(), env)?;
    Ok((wire, None))
}
