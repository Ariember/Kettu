//! CLI permission mode ranking, alias normalization, and non-escalating ceiling checks
//! matching `src/shared/permission-modes.ts` and `src/agent-host/started-mode.ts`.

use super::*;

pub(super) const STARTED_MAX: u8 = 3;
pub(super) const FULL_ACCESS_RANK: u8 = 4;

const RANKED_HARNESSES: &[&str] = &[
    "claude-code",
    "codex",
    "deepseek",
    "codebuddy",
    "antigravity",
    "grok",
    "pi",
    "omp",
    "droid",
];

const UNRANKED_FULL_ACCESS_ALIASES: &[&str] = &[
    "bypasspermissions",
    "fullaccess",
    "agent-full-access",
    "danger-full-access",
    "dangerously-skip-permissions",
    "yolo",
    "full-access",
    "full_access",
    "full access",
    "always-approve",
    "always_approve",
    "bypass",
];

const SAFE_UNRANKED_MODES: &[&str] = &[
    "default",
    "ask",
    "read-only",
    "read_only",
    "readonly",
    "plan",
];

pub(super) fn harness_of(agent_id: &str) -> &str {
    agent_id.split('~').next().unwrap_or(agent_id)
}

pub(super) fn is_ranked_harness(harness: &str) -> bool {
    RANKED_HARNESSES.contains(&harness)
}

pub(super) fn is_plan_mode(harness: &str, mode: &str) -> bool {
    mode == "plan" || (harness == "droid" && mode == "spec")
}

pub(super) fn mode_rank(harness: &str, mode: &str) -> Option<u8> {
    match harness {
        "claude-code" => match mode {
            "plan" | "default" | "dontAsk" => Some(1),
            "acceptEdits" => Some(2),
            "auto" => Some(3),
            "bypassPermissions" => Some(4),
            _ => None,
        },
        "codex" => match mode {
            "read-only" => Some(1),
            "workspace-write" => Some(2),
            "agent" | "danger-full-access-ask" => Some(3),
            "agent-full-access" => Some(4),
            _ => None,
        },
        "deepseek" => match mode {
            "plan" | "read-only" => Some(1),
            "workspace-write" => Some(2),
            "danger-full-access" => Some(4),
            _ => None,
        },
        "codebuddy" => match mode {
            "plan" | "default" | "dontAsk" => Some(1),
            "acceptEdits" => Some(2),
            "auto" => Some(3),
            "bypassPermissions" | "fullAccess" => Some(4),
            _ => None,
        },
        "antigravity" => match mode {
            "default" | "plan" => Some(1),
            "accept-edits" => Some(2),
            "auto" => Some(3),
            "dangerously-skip-permissions" => Some(4),
            _ => None,
        },
        "grok" => match mode {
            "plan" | "default" => Some(1),
            "auto" => Some(3),
            "bypassPermissions" => Some(4),
            _ => None,
        },
        "pi" => match mode {
            "default" | "plan" => Some(1),
            "accept-edits" => Some(2),
            "auto" => Some(3),
            "full-access" => Some(4),
            _ => None,
        },
        "omp" => match mode {
            "default" | "plan" => Some(1),
            "auto" => Some(3),
            "full-access" => Some(4),
            _ => None,
        },
        "droid" => match mode {
            "spec" | "normal" => Some(1),
            "auto-low" | "auto-medium" => Some(2),
            "auto-high" => Some(3),
            _ => None,
        },
        _ => None,
    }
}

fn ranked_modes(harness: &str) -> &'static [&'static str] {
    match harness {
        "claude-code" => &[
            "default",
            "acceptEdits",
            "plan",
            "auto",
            "bypassPermissions",
        ],
        "codex" => &["read-only", "workspace-write", "agent", "agent-full-access"],
        "deepseek" => &["plan", "read-only", "workspace-write", "danger-full-access"],
        "codebuddy" => &[
            "default",
            "acceptEdits",
            "plan",
            "auto",
            "bypassPermissions",
        ],
        "antigravity" => &[
            "default",
            "accept-edits",
            "auto",
            "plan",
            "dangerously-skip-permissions",
        ],
        "grok" => &["default", "auto", "plan", "bypassPermissions"],
        "pi" => &["default", "accept-edits", "auto", "plan", "full-access"],
        "omp" => &["default", "auto", "plan", "full-access"],
        "droid" => &["normal", "auto-low", "auto-medium", "spec", "auto-high"],
        _ => &[],
    }
}

pub(super) fn full_access_mode_id(harness: &str) -> Option<&'static str> {
    match harness {
        "claude-code" | "codebuddy" | "grok" => Some("bypassPermissions"),
        "codex" => Some("agent-full-access"),
        "deepseek" => Some("danger-full-access"),
        "antigravity" => Some("dangerously-skip-permissions"),
        "pi" | "omp" => Some("full-access"),
        _ => None,
    }
}

pub(super) fn default_mode(harness: &str) -> Option<&'static str> {
    match harness {
        "codex" | "deepseek" => Some("read-only"),
        "claude-code" | "codebuddy" | "antigravity" | "grok" | "pi" | "omp" => Some("default"),
        "droid" => Some("normal"),
        _ => None,
    }
}

pub(super) fn startable_modes(harness: &str, ceiling: u8) -> Vec<&'static str> {
    ranked_modes(harness)
        .iter()
        .copied()
        .filter(|mode| {
            !is_plan_mode(harness, mode)
                && mode_rank(harness, mode).is_some_and(|rank| rank <= ceiling)
        })
        .collect()
}

pub(super) fn normalize_mode_alias(harness: &str, value: &str) -> String {
    let trimmed = value.trim();
    if mode_rank(harness, trimmed).is_some() {
        return trimmed.to_owned();
    }
    let lower = trimmed.to_ascii_lowercase();
    let tier = match lower.as_str() {
        "ask" | "default" | "read-only" | "read_only" | "readonly" => Some(1u8),
        "accept-edits" | "accept_edits" | "accept edits" | "acceptedits" | "workspace-write"
        | "workspace_write" => Some(2),
        "auto" | "agent" => Some(3),
        "full-access" | "full_access" | "full access" | "fullaccess" | "bypasspermissions"
        | "bypass-permissions" | "bypass_permissions" | "always-approve" | "always_approve"
        | "agent-full-access" | "danger-full-access" => Some(FULL_ACCESS_RANK),
        _ => None,
    };
    let Some(rank) = tier else {
        return trimmed.to_owned();
    };
    if rank == FULL_ACCESS_RANK {
        return full_access_mode_id(harness)
            .map(str::to_owned)
            .unwrap_or_else(|| trimmed.to_owned());
    }
    startable_modes(harness, rank)
        .last()
        .map(|s| (*s).to_owned())
        .unwrap_or_else(|| trimmed.to_owned())
}

pub(super) fn is_unranked_full_access_mode(mode: &str, agent: Option<&str>) -> bool {
    let trimmed = mode.trim();
    let lower = trimmed.to_ascii_lowercase();
    if let Some(agent_id) = agent {
        if harness_of(agent_id) == "kimi" {
            if lower == "auto" {
                return true;
            }
            if lower == "yolo" {
                return false;
            }
        }
        if history::is_full_access_mode(trimmed, agent_id) {
            return true;
        }
    }
    UNRANKED_FULL_ACCESS_ALIASES.contains(&lower.as_str())
}

pub(super) fn is_safe_unranked_mode(mode: &str) -> bool {
    SAFE_UNRANKED_MODES.contains(&mode.trim().to_ascii_lowercase().as_str())
}

/// Checks whether a mode id may be advertised in `kettu agents list` under the CLI ceiling.
pub(super) fn is_mode_listed_for_cli(agent_id: &str, mode_id: &str) -> bool {
    let harness = harness_of(agent_id);
    if is_ranked_harness(harness) {
        if is_plan_mode(harness, mode_id) {
            return false;
        }
        let normalized = normalize_mode_alias(harness, mode_id);
        mode_rank(harness, &normalized).is_some_and(|rank| rank <= STARTED_MAX)
    } else {
        !is_unranked_full_access_mode(mode_id, Some(agent_id)) && is_safe_unranked_mode(mode_id)
    }
}

/// Rejects any requested mode exceeding the CLI permission ceiling (`STARTED_MAX = 3`).
/// Returns the normalized mode id on ranked harnesses, or the trimmed mode id on unranked ones.
pub(super) fn check_requested_cli_mode(agent_id: &str, raw_mode: &str) -> Result<String, CliError> {
    let harness = harness_of(agent_id);
    if is_ranked_harness(harness) {
        let normalized = normalize_mode_alias(harness, raw_mode);
        let rank = mode_rank(harness, &normalized);
        if rank.is_some_and(|r| r > STARTED_MAX)
            || is_unranked_full_access_mode(raw_mode, Some(agent_id))
        {
            return Err(CliError::not_allowed(format!(
                "Permission mode \"{raw_mode}\" exceeds the CLI permission ceiling (Full access is not allowed). Run `kettu agents list` to see allowed modes."
            )));
        }
        let allowed = startable_modes(harness, STARTED_MAX);
        if !allowed.iter().any(|m| *m == normalized) {
            return Err(CliError::not_allowed(format!(
                "Agent {agent_id} has no CLI-startable mode \"{raw_mode}\". Run `kettu agents list` to see allowed modes."
            )));
        }
        Ok(normalized)
    } else {
        if is_unranked_full_access_mode(raw_mode, Some(agent_id)) {
            return Err(CliError::not_allowed(format!(
                "Permission mode \"{raw_mode}\" exceeds the CLI permission ceiling (Full access is not allowed). Run `kettu agents list` to see allowed modes."
            )));
        }
        if !is_safe_unranked_mode(raw_mode) {
            return Err(CliError::not_allowed(format!(
                "Permission mode \"{raw_mode}\" exceeds the CLI permission ceiling. Run `kettu agents list` to see allowed modes."
            )));
        }
        Ok(raw_mode.trim().to_owned())
    }
}

/// Resolves the effective CLI start mode when `requested` may be omitted, never exceeding `STARTED_MAX`.
/// Returns `(effective_mode, mode_lowered)`.
pub(super) fn resolve_cli_start_mode(
    agent_id: &str,
    requested: Option<&str>,
    configured_default: Option<&str>,
    offered_modes: &[Value],
) -> Result<(Option<String>, bool), CliError> {
    if let Some(raw) = requested {
        let normalized = check_requested_cli_mode(agent_id, raw)?;
        return Ok((Some(normalized), false));
    }
    let harness = harness_of(agent_id);
    if is_ranked_harness(harness) {
        let raw_default = configured_default.or_else(|| default_mode(harness));
        let Some(def) = raw_default else {
            return Ok((None, false));
        };
        let normalized = normalize_mode_alias(harness, def);
        let Some(rank) = mode_rank(harness, &normalized) else {
            return Ok((default_mode(harness).map(str::to_owned), true));
        };
        if rank > STARTED_MAX {
            let clamped = startable_modes(harness, STARTED_MAX)
                .last()
                .map(|s| (*s).to_owned());
            return Ok((clamped, true));
        }
        if is_plan_mode(harness, &normalized) {
            let safe = startable_modes(harness, 1).last().map(|s| (*s).to_owned());
            return Ok((safe, false));
        }
        return Ok((Some(normalized), false));
    }
    // Unranked harness: clamp configured Full access or unsafe write modes down to a safe asking mode.
    if let Some(def) = configured_default {
        if !is_unranked_full_access_mode(def, Some(agent_id)) && is_safe_unranked_mode(def) {
            return Ok((Some(def.to_owned()), false));
        }
        let lowered = safe_unranked_from_offered(offered_modes)
            .ok_or_else(|| CliError::not_allowed("No safe command line mode is available."))?;
        return Ok((Some(lowered), true));
    }
    let safe = safe_unranked_from_offered(offered_modes)
        .ok_or_else(|| CliError::not_allowed("No safe command line mode is available."))?;
    Ok((Some(safe), false))
}

fn safe_unranked_from_offered(offered: &[Value]) -> Option<String> {
    for preferred in SAFE_UNRANKED_MODES {
        if let Some(found) = offered.iter().find_map(|m| {
            let id = m["id"].as_str()?;
            id.trim().eq_ignore_ascii_case(preferred).then_some(id)
        }) {
            return Some(found.to_owned());
        }
    }
    None
}

pub(super) fn mode_display_name(agent_id: &str, mode_id: &str, offered: &[Value]) -> String {
    if let Some(name) = offered
        .iter()
        .find(|m| m["id"].as_str() == Some(mode_id))
        .and_then(|m| m["name"].as_str())
        .filter(|s| !s.trim().is_empty())
    {
        return name.to_owned();
    }
    match (harness_of(agent_id), mode_id) {
        ("codex", "read-only") => "Read-only",
        ("codex", "workspace-write") => "Workspace write",
        ("codex", "agent" | "danger-full-access-ask") => "Auto",
        (_, "default") => "Ask",
        (_, "acceptEdits" | "accept-edits") => "Accept edits",
        (_, "auto") => "Auto",
        (_, "plan") => "Plan",
        ("droid", "normal") => "Normal",
        ("droid", "auto-low") => "Auto (Low)",
        ("droid", "auto-medium") => "Auto (Medium)",
        ("droid", "auto-high") => "Auto (High)",
        ("droid", "spec") => "Spec",
        _ => mode_id,
    }
    .to_owned()
}
