//! Pure helpers and inline ROLE.md edit/conflict state for Bot Overview.

use gpui::{Entity, Subscription};
use gpui_component::input::TextareaState;
use serde_json::{Map, Value, json};

use crate::{bots_live::ResourceHostTarget, ui::Theme};

pub(super) const BOT_DESCRIPTION_CHARS: usize = 240;
pub(super) const BOT_ROLE_CHARS: usize = 20_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct HomeComputerInfo {
    pub(super) name: String,
    pub(super) platform: String,
    pub(super) online: bool,
}

fn is_generic_computer_label(name: &str) -> bool {
    let trimmed = name.trim();
    trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("this computer")
        || trimmed == "本机"
        || trimmed == "当前电脑"
}

pub(super) fn platform_label(platform: &str) -> Option<&'static str> {
    match platform {
        "darwin" => Some("macOS"),
        "win32" => Some("Windows"),
        "linux" => Some("Linux"),
        _ => None,
    }
}

/// Resolves the Bot's real home computer hostname and platform without falling back to
/// a generic placeholder when a real host label is available.
pub(super) fn resolve_home_computer_info(
    targets: &[ResourceHostTarget],
    is_remote: bool,
    sidebar_host_name: &str,
    local_env_name: Option<&str>,
    t: Theme,
) -> HomeComputerInfo {
    let self_target = targets.iter().find(|h| h.self_host || h.host_id.is_none());
    let platform = self_target.map(|h| h.platform.clone()).unwrap_or_default();
    let online = self_target.is_none_or(|h| h.online);

    if let Some(target) = self_target
        && !is_generic_computer_label(&target.name)
    {
        return HomeComputerInfo {
            name: target.name.trim().to_owned(),
            platform,
            online,
        };
    }

    if is_remote && !is_generic_computer_label(sidebar_host_name) {
        return HomeComputerInfo {
            name: sidebar_host_name.trim().to_owned(),
            platform,
            online,
        };
    }

    if !is_remote
        && let Some(env_name) = local_env_name
        && !is_generic_computer_label(env_name)
    {
        return HomeComputerInfo {
            name: env_name.trim().to_owned(),
            platform,
            online,
        };
    }

    HomeComputerInfo {
        name: t.tr("This computer", "本机").to_owned(),
        platform,
        online,
    }
}

/// Port of upstream `summaryOf(role)` (`bot-page-model.ts`): extracts the first sentence of
/// `ROLE.md` (stripping leading `#` heading syntax) capped at `BOT_DESCRIPTION_CHARS`.
pub(super) fn summary_of_role(role: &str) -> String {
    let trimmed = role.trim();
    let stripped = trimmed.trim_start_matches('#').trim_start();
    let mut end = stripped.len();
    for (idx, ch) in stripped.char_indices() {
        if matches!(ch, '。' | '．' | '.' | '!' | '?' | '！' | '？' | '\n') {
            end = if ch == '\n' { idx } else { idx + ch.len_utf8() };
            break;
        }
    }
    stripped[..end]
        .trim()
        .chars()
        .take(BOT_DESCRIPTION_CHARS)
        .collect()
}

pub(super) fn role_line_count(role: &str) -> usize {
    let trimmed = role.trim();
    if trimmed.is_empty() {
        0
    } else {
        trimmed.lines().count()
    }
}

/// Detects whether `ROLE.md` defines a delivery rule heading (`#` / `##` / `###` containing
/// `交付` or `deliver`, case-insensitive), matching upstream `DELIVERY_HEADING`.
pub(super) fn role_has_delivery_rule(role: &str) -> bool {
    role.lines().any(|line| {
        let trimmed = line.trim_start();
        if !trimmed.starts_with('#') {
            return false;
        }
        let hashes = trimmed.chars().take_while(|&c| c == '#').count();
        if !(1..=3).contains(&hashes) {
            return false;
        }
        let heading = trimmed[hashes..].trim();
        heading.contains("交付") || heading.to_ascii_lowercase().contains("deliver")
    })
}

/// Builds the partial `update` patch for inline `ROLE.md` editing, preserving strict
/// `expectedRoleHash` optimistic locking (never bypassing host conflict detection).
pub(super) fn build_inline_role_patch(
    draft: &str,
    current_role: &str,
    expected_role_hash: Option<&str>,
) -> Result<Option<Map<String, Value>>, &'static str> {
    if draft == current_role {
        return Ok(None);
    }
    if draft.encode_utf16().count() > BOT_ROLE_CHARS {
        return Err("text_too_long");
    }
    let Some(hash) = expected_role_hash.filter(|h| !h.is_empty()) else {
        return Err("conflict");
    };
    let mut patch = Map::new();
    patch.insert("roleMarkdown".into(), json!(draft));
    patch.insert("description".into(), json!(summary_of_role(draft)));
    patch.insert("expectedRoleHash".into(), json!(hash));
    Ok(Some(patch))
}

#[derive(Default)]
pub(super) struct InlineRoleFlags {
    pub(super) editing: bool,
    pub(super) base_role: String,
    pub(super) base_hash: Option<String>,
    pub(super) awaiting_save: bool,
    pub(super) submitted_role: Option<String>,
    pub(super) conflict_banner: bool,
    pub(super) error_code: Option<String>,
}

pub(super) struct InlineRoleDraftState {
    pub(super) input: Entity<TextareaState>,
    pub(super) _sub: Subscription,
    pub(super) flags: InlineRoleFlags,
}

impl InlineRoleDraftState {
    pub(super) fn new(input: Entity<TextareaState>, sub: Subscription) -> Self {
        Self {
            input,
            _sub: sub,
            flags: InlineRoleFlags::default(),
        }
    }
}

/// Reconciles inline ROLE.md edit state against incoming host updates and mutation completion.
pub(super) fn reconcile_inline_role_flags(
    flags: &mut InlineRoleFlags,
    bot_role: &str,
    bot_hash: Option<&str>,
    is_mutating: bool,
    action_error: Option<&str>,
) {
    if !flags.editing {
        flags.awaiting_save = false;
        flags.submitted_role = None;
        flags.conflict_banner = false;
        flags.error_code = None;
        return;
    }

    if flags.awaiting_save {
        if is_mutating {
            return;
        }
        flags.awaiting_save = false;
        if let Some(code) = action_error {
            if code == "conflict" {
                flags.conflict_banner = true;
            }
            flags.error_code = Some(code.to_owned());
            return;
        }
        if flags.submitted_role.as_deref() == Some(bot_role) {
            flags.editing = false;
            flags.submitted_role = None;
            flags.conflict_banner = false;
            flags.error_code = None;
            flags.base_role = bot_role.to_owned();
            flags.base_hash = bot_hash.map(str::to_owned);
            return;
        }
    }

    // External modification while the user is editing: flag conflict without overwriting draft.
    if let Some(base) = flags.base_hash.as_deref()
        && let Some(current) = bot_hash
        && current != base
    {
        flags.conflict_banner = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::Theme;

    fn test_theme(zh: bool) -> Theme {
        Theme {
            dark: false,
            zh,
            ui: 13.0,
            prose: 14.0,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    #[test]
    fn resolve_home_computer_prefers_real_target_then_sidebar_then_env() {
        let targets = vec![ResourceHostTarget {
            host_id: None,
            name: "Studio-Mac".into(),
            platform: "darwin".into(),
            online: true,
            self_host: true,
            projects: vec![],
        }];
        let info = resolve_home_computer_info(
            &targets,
            false,
            "Remote-Box",
            Some("LOCAL-PC"),
            test_theme(false),
        );
        assert_eq!(info.name, "Studio-Mac");
        assert_eq!(info.platform, "darwin");
        assert_eq!(platform_label(&info.platform), Some("macOS"));
        assert!(info.online);

        let generic_targets = vec![ResourceHostTarget {
            host_id: None,
            name: "This computer".into(),
            platform: "linux".into(),
            online: false,
            self_host: true,
            projects: vec![],
        }];
        let remote_info = resolve_home_computer_info(
            &generic_targets,
            true,
            "Build-Server",
            Some("LOCAL-PC"),
            test_theme(false),
        );
        assert_eq!(remote_info.name, "Build-Server");
        assert_eq!(platform_label(&remote_info.platform), Some("Linux"));
        assert!(!remote_info.online);

        let local_info = resolve_home_computer_info(
            &generic_targets,
            false,
            "Build-Server",
            Some("DEV-WIN11"),
            test_theme(false),
        );
        assert_eq!(local_info.name, "DEV-WIN11");
        assert_eq!(platform_label("win32"), Some("Windows"));
        assert_eq!(platform_label("unknown"), None);

        let fallback = resolve_home_computer_info(&[], false, "", None, test_theme(true));
        assert_eq!(fallback.name, "本机");
    }

    #[test]
    fn summary_of_role_and_delivery_heading_match_upstream() {
        assert_eq!(
            summary_of_role("# Release Helper\nChecks tags and changelogs."),
            "Release Helper"
        );
        assert_eq!(
            summary_of_role("负责检查发版清单。不要直接改主分支。"),
            "负责检查发版清单。"
        );
        assert_eq!(
            summary_of_role("Handles CI triage! Escalates flaky tests."),
            "Handles CI triage!"
        );
        let long = "a".repeat(300);
        assert_eq!(
            summary_of_role(&long).chars().count(),
            BOT_DESCRIPTION_CHARS
        );

        assert!(role_has_delivery_rule(
            "## Delivery\nPush branch and open PR."
        ));
        assert!(role_has_delivery_rule("### 交付规则\n通过测试后合并。"));
        assert!(!role_has_delivery_rule("Always deliver concise updates."));
    }

    #[test]
    fn build_inline_role_patch_enforces_hash_and_limits() {
        assert_eq!(
            build_inline_role_patch("Same", "Same", Some("abc123")),
            Ok(None)
        );
        assert_eq!(
            build_inline_role_patch("Changed", "Old", None),
            Err("conflict")
        );
        let huge = "x".repeat(BOT_ROLE_CHARS + 1);
        assert_eq!(
            build_inline_role_patch(&huge, "Old", Some("abc123")),
            Err("text_too_long")
        );
        let patch = build_inline_role_patch("# QA Bot\nRuns tests.", "Old", Some("deadbeef"))
            .expect("valid")
            .expect("some");
        assert_eq!(patch["roleMarkdown"], json!("# QA Bot\nRuns tests."));
        assert_eq!(patch["description"], json!("QA Bot"));
        assert_eq!(patch["expectedRoleHash"], json!("deadbeef"));
    }

    #[test]
    fn reconcile_inline_role_flags_handles_external_conflict_save_conflict_and_success() {
        // 1. External hash change flags conflict while keeping editing open.
        let mut flags = InlineRoleFlags {
            editing: true,
            base_role: "v1".into(),
            base_hash: Some("h1".into()),
            ..Default::default()
        };
        reconcile_inline_role_flags(&mut flags, "v2-remote", Some("h2"), false, None);
        assert!(flags.editing);
        assert!(flags.conflict_banner);

        // 2. Host rejects save with conflict: keeps draft open and surfaces conflict banner.
        let mut flags2 = InlineRoleFlags {
            editing: true,
            base_role: "v1".into(),
            base_hash: Some("h1".into()),
            awaiting_save: true,
            submitted_role: Some("v2-local".into()),
            ..Default::default()
        };
        reconcile_inline_role_flags(
            &mut flags2,
            "v2-remote",
            Some("h2"),
            false,
            Some("conflict"),
        );
        assert!(flags2.editing);
        assert!(!flags2.awaiting_save);
        assert!(flags2.conflict_banner);
        assert_eq!(flags2.error_code.as_deref(), Some("conflict"));

        // 3. Host accepts save: closes inline editor cleanly.
        let mut flags3 = InlineRoleFlags {
            editing: true,
            base_role: "v1".into(),
            base_hash: Some("h1".into()),
            awaiting_save: true,
            submitted_role: Some("v2-local".into()),
            ..Default::default()
        };
        reconcile_inline_role_flags(&mut flags3, "v2-local", Some("h3"), false, None);
        assert!(!flags3.editing);
        assert!(!flags3.awaiting_save);
        assert!(!flags3.conflict_banner);
        assert_eq!(flags3.base_hash.as_deref(), Some("h3"));

        // 4. Non-conflict save error keeps editing open and surfaces the error code without conflict banner.
        let mut flags4 = InlineRoleFlags {
            editing: true,
            base_role: "v1".into(),
            base_hash: Some("h1".into()),
            awaiting_save: true,
            submitted_role: Some("v2-local".into()),
            ..Default::default()
        };
        reconcile_inline_role_flags(
            &mut flags4,
            "v1",
            Some("h1"),
            false,
            Some("operation_restricted"),
        );
        assert!(flags4.editing);
        assert!(!flags4.awaiting_save);
        assert!(!flags4.conflict_banner);
        assert_eq!(flags4.error_code.as_deref(), Some("operation_restricted"));
    }
}
