//! Real built-in Oinas Skills and built-in `kettu` MCP capability catalog.
//!
//! Mirrors `src/agent-host/guide/topics.ts`, `src/agent-host/guide/guide.ts`,
//! `src/agent-host/artifacts/service.ts`, `src/agent-host/artifacts/tool-groups.ts`,
//! `src/agent-host/artifacts/service-catalog.ts`, `src/agent-host/tool-gateway.ts`,
//! `src/shared/kettu-builtin.ts`, and `native/desktop/preview/live-builtin-edits.ts`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use serde_json::{Map, Value, json};

use crate::desktop::agents::catalog::harness_of;

use super::storage::{
    MarketSettings, NEEDS_HOST, SkillFileEntry, SkillTree, has_configured_ssh_servers,
    prepare_settings_for_write, read_latest_kettu_skill_tree, write_settings_json,
};
use super::text::{
    KETTU_BUILTIN_GROUPS, MAX_DESC_CHARS, MAX_TITLE_CHARS, display_title, is_kettu_builtin_group,
    is_real_agent, sanitize_market_text,
};

/// Live runtime listener status supplied by the host broker when available.
///
/// Never fabricate `builtin_running = true` when no live built-in MCP server
/// listener is actually running.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MarketListenerStatus {
    /// Whether the built-in Oinas MCP HTTP listener is currently running.
    pub builtin_running: bool,
    /// Whether the built-in Oinas MCP listener has an active startup/runtime error.
    pub builtin_has_error: bool,
    /// Whether external MCP access is currently enabled on the live listener.
    pub external_enabled: bool,
    /// Whether the external HTTP MCP listener is currently active.
    pub external_http_enabled: bool,
    /// Actual bound loopback port for external HTTP MCP, if listening.
    pub external_http_port: Option<u16>,
    /// Single-line external HTTP listener error, if any.
    pub external_http_error: Option<String>,
    /// Current active external MCP client connections.
    pub external_active_connections: usize,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct BuiltinFeatureFlags {
    pub(crate) computer: bool,
    pub(crate) market: bool,
    pub(crate) extensions: bool,
    pub(crate) workflows: bool,
    pub(crate) suggest: bool,
    pub(crate) memory: bool,
    pub(crate) ssh: bool,
    pub(crate) devices: bool,
}

impl BuiltinFeatureFlags {
    pub(crate) fn from_profile(
        profile: &Path,
        settings: &MarketSettings,
        signed_in: bool,
    ) -> Result<Self, &'static str> {
        let ssh = has_configured_ssh_servers(profile)?;
        Ok(Self {
            computer: settings.computer_use_enabled,
            market: settings.cloud_enabled && signed_in,
            extensions: true,
            workflows: settings.workflows_enabled,
            suggest: settings.workflow_suggest,
            memory: settings.memory_enabled,
            ssh,
            devices: true,
        })
    }
}

/// Reads whether the real profile has a signed-in Kettu account using the
/// existing read-only `account` service (never decrypts secrets or hits network).
pub(crate) fn profile_account_signed_in(profile: &Path, settings: &MarketSettings) -> bool {
    if !settings.cloud_enabled {
        return false;
    }
    let raw_val = Value::Object(settings.raw_obj.clone());
    crate::desktop::account::service(profile, &raw_val, &json!({ "action": "profile" }))
        .ok()
        .and_then(|v| {
            v.get("account")
                .and_then(|a| a.get("state"))
                .and_then(Value::as_str)
                .map(|s| s == "signed-in")
        })
        .unwrap_or(false)
}

#[derive(Clone, Copy)]
struct BuiltinToolSpec {
    name: &'static str,
    group: &'static str,
    description: &'static str,
    asks: bool,
    read_only: bool,
    locked: bool,
    core: bool,
    always_load: bool,
    bytes: u64,
}

/// Static built-in Kettu MCP tool summaries matching `ArtifactService::toolSummaries()`.
const BUILTIN_TOOL_SPECS: &[BuiltinToolSpec] = &[
    // Infrastructure / locked protocol tools (sessions)
    BuiltinToolSpec {
        name: "read_kettu_guide",
        group: "sessions",
        description: "Explains when and how to use Oinas's tools by topic.",
        asks: false,
        read_only: true,
        locked: true,
        core: true,
        always_load: true,
        bytes: 640,
    },
    BuiltinToolSpec {
        name: "list_skills",
        group: "sessions",
        description: "Lists the skills installed for this agent.",
        asks: false,
        read_only: true,
        locked: true,
        core: true,
        always_load: true,
        bytes: 320,
    },
    BuiltinToolSpec {
        name: "read_skill",
        group: "sessions",
        description: "Reads a skill's instructions or attached file.",
        asks: false,
        read_only: true,
        locked: true,
        core: false,
        always_load: false,
        bytes: 420,
    },
    BuiltinToolSpec {
        name: "suggest_next_message",
        group: "sessions",
        description: "Suggests a short follow-up prompt for the user.",
        asks: false,
        read_only: false,
        locked: true,
        core: true,
        always_load: false,
        bytes: 360,
    },
    // Artifacts
    BuiltinToolSpec {
        name: "create_artifact",
        group: "artifacts",
        description: "Creates a new Oinas artifact (web page, document, slide deck, or sheet).",
        asks: false,
        read_only: false,
        locked: false,
        core: true,
        always_load: true,
        bytes: 1620,
    },
    BuiltinToolSpec {
        name: "read_artifact",
        group: "artifacts",
        description: "Reads an artifact's metadata or file contents.",
        asks: false,
        read_only: true,
        locked: false,
        core: true,
        always_load: true,
        bytes: 820,
    },
    BuiltinToolSpec {
        name: "update_artifact",
        group: "artifacts",
        description: "Updates files or metadata of an existing Oinas artifact.",
        asks: false,
        read_only: false,
        locked: false,
        core: true,
        always_load: true,
        bytes: 1480,
    },
    BuiltinToolSpec {
        name: "list_artifacts",
        group: "artifacts",
        description: "Lists artifacts in the current project or session.",
        asks: false,
        read_only: true,
        locked: false,
        core: true,
        always_load: false,
        bytes: 540,
    },
    BuiltinToolSpec {
        name: "delete_artifact",
        group: "artifacts",
        description: "Moves an artifact to trash.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 380,
    },
    BuiltinToolSpec {
        name: "list_artifact_versions",
        group: "artifacts",
        description: "Lists saved versions of an artifact.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 420,
    },
    BuiltinToolSpec {
        name: "restore_artifact_version",
        group: "artifacts",
        description: "Restores a previous version of an artifact.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 440,
    },
    BuiltinToolSpec {
        name: "list_artifact_types",
        group: "artifacts",
        description: "Lists installed artifact templates and types.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 400,
    },
    BuiltinToolSpec {
        name: "read_artifact_type",
        group: "artifacts",
        description: "Reads the schema and guide for an artifact type.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 460,
    },
    BuiltinToolSpec {
        name: "create_artifact_from_type",
        group: "artifacts",
        description: "Creates an artifact from a typed template.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 780,
    },
    BuiltinToolSpec {
        name: "read_comments",
        group: "artifacts",
        description: "Reads user review comments on an artifact.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 520,
    },
    BuiltinToolSpec {
        name: "reply_comment",
        group: "artifacts",
        description: "Replies to a user comment thread on an artifact.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 480,
    },
    BuiltinToolSpec {
        name: "resolve_comment",
        group: "artifacts",
        description: "Marks an artifact comment thread resolved.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 420,
    },
    BuiltinToolSpec {
        name: "read_artifact_data",
        group: "artifacts",
        description: "Reads persisted runtime key-value data for an artifact.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 520,
    },
    BuiltinToolSpec {
        name: "write_artifact_data",
        group: "artifacts",
        description: "Writes persisted runtime key-value data for an artifact.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 560,
    },
    // Sessions
    BuiltinToolSpec {
        name: "list_targets",
        group: "sessions",
        description: "Lists projects and computers available for dispatching sessions.",
        asks: false,
        read_only: true,
        locked: false,
        core: true,
        always_load: false,
        bytes: 580,
    },
    BuiltinToolSpec {
        name: "list_agents",
        group: "sessions",
        description: "Lists installed coding agents and their availability.",
        asks: false,
        read_only: true,
        locked: false,
        core: true,
        always_load: false,
        bytes: 540,
    },
    BuiltinToolSpec {
        name: "list_sessions",
        group: "sessions",
        description: "Lists Oinas sessions in a project or workspace.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 620,
    },
    BuiltinToolSpec {
        name: "get_session",
        group: "sessions",
        description: "Reads status and recent reply metadata for a session.",
        asks: false,
        read_only: true,
        locked: false,
        core: true,
        always_load: false,
        bytes: 580,
    },
    BuiltinToolSpec {
        name: "read_session_history",
        group: "sessions",
        description: "Reads message turns from another session's transcript.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 600,
    },
    BuiltinToolSpec {
        name: "start_session",
        group: "sessions",
        description: "Starts a new session with an agent in a project.",
        asks: false,
        read_only: false,
        locked: false,
        core: true,
        always_load: false,
        bytes: 1320,
    },
    BuiltinToolSpec {
        name: "send_message",
        group: "sessions",
        description: "Sends a follow-up message to an existing session.",
        asks: false,
        read_only: false,
        locked: false,
        core: true,
        always_load: false,
        bytes: 720,
    },
    BuiltinToolSpec {
        name: "stop_session",
        group: "sessions",
        description: "Stops a running turn in a session.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 400,
    },
    BuiltinToolSpec {
        name: "rename_session",
        group: "sessions",
        description: "Renames an Oinas session.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 420,
    },
    BuiltinToolSpec {
        name: "archive_session",
        group: "sessions",
        description: "Archives a session.",
        asks: false,
        read_only: false,
        locked: false,
        core: true,
        always_load: false,
        bytes: 420,
    },
    BuiltinToolSpec {
        name: "archive_completed_subsessions",
        group: "sessions",
        description: "Archives finished child sessions of the current thread.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 460,
    },
    BuiltinToolSpec {
        name: "unarchive_session",
        group: "sessions",
        description: "Restores an archived session.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 400,
    },
    BuiltinToolSpec {
        name: "mark_session_read",
        group: "sessions",
        description: "Clears the unread indicator on a session.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 380,
    },
    BuiltinToolSpec {
        name: "set_session_visibility",
        group: "sessions",
        description: "Changes whether a Bot work session appears in project sidebars.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 460,
    },
    BuiltinToolSpec {
        name: "switch_session_agent",
        group: "sessions",
        description: "Switches the agent assigned to an existing session.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 580,
    },
    BuiltinToolSpec {
        name: "request_decision",
        group: "sessions",
        description: "Asks the user to choose among 2-4 visual options.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 920,
    },
    BuiltinToolSpec {
        name: "post_inbox",
        group: "sessions",
        description: "Posts a non-blocking update or action item to Inbox.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 640,
    },
    // Plan
    BuiltinToolSpec {
        name: "set_plan",
        group: "plan",
        description: "Updates the visible multi-step task plan for this session.",
        asks: false,
        read_only: false,
        locked: false,
        core: true,
        always_load: false,
        bytes: 620,
    },
    // Reports
    BuiltinToolSpec {
        name: "report_problem",
        group: "reports",
        description: "Drafts a bug report for Oinas itself for the user to send.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 540,
    },
    // Browser
    BuiltinToolSpec {
        name: "browser_targets",
        group: "browser",
        description: "Lists browser targets and open tabs.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 460,
    },
    BuiltinToolSpec {
        name: "browser_select_target",
        group: "browser",
        description: "Selects a browser target for subsequent browser calls.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 480,
    },
    BuiltinToolSpec {
        name: "browser_navigate",
        group: "browser",
        description: "Opens or navigates a web page in Oinas's browser.",
        asks: false,
        read_only: false,
        locked: false,
        core: true,
        always_load: false,
        bytes: 680,
    },
    BuiltinToolSpec {
        name: "browser_navigate_back",
        group: "browser",
        description: "Navigates back in the active browser tab.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 340,
    },
    BuiltinToolSpec {
        name: "browser_reload",
        group: "browser",
        description: "Reloads the active browser tab.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 340,
    },
    BuiltinToolSpec {
        name: "browser_snapshot",
        group: "browser",
        description: "Captures an accessibility snapshot of the active web page.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 460,
    },
    BuiltinToolSpec {
        name: "browser_click",
        group: "browser",
        description: "Clicks an element on the active web page.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 520,
    },
    BuiltinToolSpec {
        name: "browser_type",
        group: "browser",
        description: "Types text into a focused or referenced web input.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 540,
    },
    BuiltinToolSpec {
        name: "browser_press_key",
        group: "browser",
        description: "Presses a keyboard key in the active browser tab.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 420,
    },
    BuiltinToolSpec {
        name: "browser_scroll",
        group: "browser",
        description: "Scrolls the page or a scrollable container.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 480,
    },
    BuiltinToolSpec {
        name: "browser_select_option",
        group: "browser",
        description: "Selects an option in a dropdown on the page.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 460,
    },
    BuiltinToolSpec {
        name: "browser_upload_file",
        group: "browser",
        description: "Uploads a local file into a web page file input.",
        asks: true,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 520,
    },
    BuiltinToolSpec {
        name: "browser_take_screenshot",
        group: "browser",
        description: "Takes a screenshot of the active browser page.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 500,
    },
    BuiltinToolSpec {
        name: "browser_wait_for",
        group: "browser",
        description: "Waits for text or elapsed time in the active page.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 460,
    },
    BuiltinToolSpec {
        name: "browser_console_messages",
        group: "browser",
        description: "Reads browser console logs from the active tab.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 440,
    },
    BuiltinToolSpec {
        name: "browser_network_requests",
        group: "browser",
        description: "Reads recorded network requests from the active tab.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 460,
    },
    BuiltinToolSpec {
        name: "browser_evaluate",
        group: "browser",
        description: "Evaluates a JavaScript expression in the active page.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 480,
    },
    BuiltinToolSpec {
        name: "browser_ask_user",
        group: "browser",
        description: "Pauses to let the user interact with the browser directly.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 460,
    },
    BuiltinToolSpec {
        name: "browser_tabs",
        group: "browser",
        description: "Lists, switches, opens, or closes Oinas browser tabs.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 540,
    },
    BuiltinToolSpec {
        name: "browser_resize",
        group: "browser",
        description: "Resizes the browser viewport.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 400,
    },
    // Devices
    BuiltinToolSpec {
        name: "device_list",
        group: "devices",
        description: "Lists available iOS simulators, Android emulators, and connected phones.",
        asks: false,
        read_only: true,
        locked: false,
        core: true,
        always_load: false,
        bytes: 460,
    },
    BuiltinToolSpec {
        name: "device_open",
        group: "devices",
        description: "Opens and claims a mobile device or simulator for this session.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 480,
    },
    BuiltinToolSpec {
        name: "device_close",
        group: "devices",
        description: "Releases the claimed mobile device or simulator.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 360,
    },
    BuiltinToolSpec {
        name: "device_snapshot",
        group: "devices",
        description: "Reads the current UI hierarchy of the open mobile device.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 440,
    },
    BuiltinToolSpec {
        name: "device_tap",
        group: "devices",
        description: "Taps a control or coordinate on the mobile screen.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 500,
    },
    BuiltinToolSpec {
        name: "device_fill",
        group: "devices",
        description: "Fills a text field on the mobile screen.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 460,
    },
    BuiltinToolSpec {
        name: "device_type",
        group: "devices",
        description: "Types text on the mobile device.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 400,
    },
    BuiltinToolSpec {
        name: "device_scroll",
        group: "devices",
        description: "Scrolls on the mobile device.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 420,
    },
    BuiltinToolSpec {
        name: "device_swipe",
        group: "devices",
        description: "Swipes across the mobile screen.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 480,
    },
    BuiltinToolSpec {
        name: "device_press_button",
        group: "devices",
        description: "Presses a hardware button on the mobile device.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 440,
    },
    BuiltinToolSpec {
        name: "device_rotate",
        group: "devices",
        description: "Rotates the mobile device orientation.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 380,
    },
    BuiltinToolSpec {
        name: "device_screenshot",
        group: "devices",
        description: "Captures a screenshot from the mobile device.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 400,
    },
    BuiltinToolSpec {
        name: "device_install_app",
        group: "devices",
        description: "Installs an app package onto the mobile device.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 440,
    },
    BuiltinToolSpec {
        name: "device_launch_app",
        group: "devices",
        description: "Launches an installed app on the mobile device.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 420,
    },
    BuiltinToolSpec {
        name: "device_terminate_app",
        group: "devices",
        description: "Terminates a running app on the mobile device.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 420,
    },
    BuiltinToolSpec {
        name: "device_open_url",
        group: "devices",
        description: "Opens a URL or deep link on the mobile device.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 400,
    },
    BuiltinToolSpec {
        name: "device_logs",
        group: "devices",
        description: "Reads recent system or app logs from the mobile device.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 440,
    },
    BuiltinToolSpec {
        name: "device_set_appearance",
        group: "devices",
        description: "Switches light or dark appearance on the simulator.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 400,
    },
    BuiltinToolSpec {
        name: "device_set_location",
        group: "devices",
        description: "Sets simulated GPS coordinates on the device.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 440,
    },
    BuiltinToolSpec {
        name: "device_set_permission",
        group: "devices",
        description: "Grants or revokes an app permission on the simulator.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 460,
    },
    // Terminal
    BuiltinToolSpec {
        name: "terminal_list",
        group: "terminal",
        description: "Lists visible terminals in this session.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 420,
    },
    BuiltinToolSpec {
        name: "terminal_run",
        group: "terminal",
        description: "Runs a command in a visible Oinas terminal tab.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 720,
    },
    BuiltinToolSpec {
        name: "terminal_read",
        group: "terminal",
        description: "Reads recent output from a visible terminal.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 520,
    },
    BuiltinToolSpec {
        name: "terminal_wait",
        group: "terminal",
        description: "Waits for a visible terminal command to settle or match text.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 560,
    },
    BuiltinToolSpec {
        name: "terminal_input",
        group: "terminal",
        description: "Sends text or keystrokes to an interactive terminal.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 480,
    },
    BuiltinToolSpec {
        name: "terminal_stop",
        group: "terminal",
        description: "Interrupts or closes a visible terminal.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 420,
    },
    BuiltinToolSpec {
        name: "terminal_rename",
        group: "terminal",
        description: "Renames a visible terminal tab.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 380,
    },
    // Computer use (conditional on flags.computer)
    BuiltinToolSpec {
        name: "computer_list_apps",
        group: "computer",
        description: "Lists running desktop applications.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 420,
    },
    BuiltinToolSpec {
        name: "computer_list_windows",
        group: "computer",
        description: "Lists visible desktop windows.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 460,
    },
    BuiltinToolSpec {
        name: "computer_get_window_state",
        group: "computer",
        description: "Reads accessibility tree and state for a desktop window.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 520,
    },
    BuiltinToolSpec {
        name: "computer_click",
        group: "computer",
        description: "Clicks a desktop UI element or coordinate.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 540,
    },
    BuiltinToolSpec {
        name: "computer_type_text",
        group: "computer",
        description: "Types text into the focused desktop window.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 460,
    },
    BuiltinToolSpec {
        name: "computer_press_key",
        group: "computer",
        description: "Presses a key on the desktop.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 440,
    },
    BuiltinToolSpec {
        name: "computer_hotkey",
        group: "computer",
        description: "Triggers a keyboard shortcut on the desktop.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 460,
    },
    BuiltinToolSpec {
        name: "computer_scroll",
        group: "computer",
        description: "Scrolls inside a desktop window.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 480,
    },
    BuiltinToolSpec {
        name: "computer_drag",
        group: "computer",
        description: "Drags between two desktop coordinates.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 500,
    },
    BuiltinToolSpec {
        name: "computer_invoke_menu",
        group: "computer",
        description: "Invokes a menu bar item in a desktop app.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 480,
    },
    BuiltinToolSpec {
        name: "computer_screen_snapshot",
        group: "computer",
        description: "Captures a screenshot of the active desktop window or screen.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 480,
    },
    BuiltinToolSpec {
        name: "computer_screen_act",
        group: "computer",
        description: "Performs a visual screen action on the desktop.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 560,
    },
    // Memory (conditional on flags.memory)
    BuiltinToolSpec {
        name: "list_memories",
        group: "memory",
        description: "Lists saved memory entries across scopes.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 520,
    },
    BuiltinToolSpec {
        name: "read_memory",
        group: "memory",
        description: "Reads a saved memory entry by id.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 420,
    },
    BuiltinToolSpec {
        name: "remember",
        group: "memory",
        description: "Stores a concise durable memory for future sessions.",
        asks: false,
        read_only: false,
        locked: false,
        core: true,
        always_load: false,
        bytes: 680,
    },
    BuiltinToolSpec {
        name: "update_memory",
        group: "memory",
        description: "Updates an existing memory entry.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 560,
    },
    BuiltinToolSpec {
        name: "forget_memory",
        group: "memory",
        description: "Deletes a saved memory entry.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 400,
    },
    // Workflows (conditional on flags.workflows)
    BuiltinToolSpec {
        name: "list_workflows",
        group: "workflows",
        description: "Lists available workflows in the library and Marketplace.",
        asks: false,
        read_only: true,
        locked: false,
        core: true,
        always_load: false,
        bytes: 540,
    },
    BuiltinToolSpec {
        name: "get_workflow",
        group: "workflows",
        description: "Reads a workflow definition and its steps.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 480,
    },
    BuiltinToolSpec {
        name: "list_tasks",
        group: "workflows",
        description: "Lists workflow task runs.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 460,
    },
    BuiltinToolSpec {
        name: "get_task",
        group: "workflows",
        description: "Reads status and step outputs for a workflow task.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 480,
    },
    BuiltinToolSpec {
        name: "suggest_workflow",
        group: "workflows",
        description: "Suggests starting a multi-step workflow for the user's task.",
        asks: false,
        read_only: false,
        locked: false,
        core: true,
        always_load: false,
        bytes: 840,
    },
    BuiltinToolSpec {
        name: "revoke_workflow_suggestion",
        group: "workflows",
        description: "Withdraws a pending workflow suggestion card.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 420,
    },
    BuiltinToolSpec {
        name: "create_workflow",
        group: "workflows",
        description: "Drafts and saves a new workflow YAML for user approval.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 720,
    },
    // Marketplace extensions + publishing
    BuiltinToolSpec {
        name: "search_marketplace",
        group: "marketplace",
        description: "Searches Marketplace skills, workflows, and MCP servers.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 620,
    },
    BuiltinToolSpec {
        name: "list_extensions",
        group: "marketplace",
        description: "Lists installed and built-in skills and themes.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 540,
    },
    BuiltinToolSpec {
        name: "install_extension",
        group: "marketplace",
        description: "Installs a Marketplace skill or theme.",
        asks: true,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 680,
    },
    BuiltinToolSpec {
        name: "switch_extension",
        group: "marketplace",
        description: "Turns an installed or built-in skill or theme on or off.",
        asks: true,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 620,
    },
    BuiltinToolSpec {
        name: "marketplace_check",
        group: "marketplace",
        description: "Validates a local skill, workflow, or MCP listing before publishing.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 580,
    },
    BuiltinToolSpec {
        name: "marketplace_publish",
        group: "marketplace",
        description: "Publishes a skill, workflow, or MCP listing to the Kettu Marketplace.",
        asks: true,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 820,
    },
    BuiltinToolSpec {
        name: "marketplace_mine",
        group: "marketplace",
        description: "Lists Marketplace listings owned by the signed-in account.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 460,
    },
    BuiltinToolSpec {
        name: "marketplace_unlist",
        group: "marketplace",
        description: "Unlists a published Marketplace listing.",
        asks: true,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 460,
    },
    BuiltinToolSpec {
        name: "marketplace_delete",
        group: "marketplace",
        description: "Deletes a published Marketplace listing.",
        asks: true,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 460,
    },
    // Settings
    BuiltinToolSpec {
        name: "find_settings",
        group: "settings",
        description: "Finds Oinas settings matching a keyword or topic.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 480,
    },
    BuiltinToolSpec {
        name: "open_settings",
        group: "settings",
        description: "Opens a specific Oinas settings section for the user.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 420,
    },
    BuiltinToolSpec {
        name: "change_settings",
        group: "settings",
        description: "Changes one or more Oinas settings when asked by the user.",
        asks: true,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 680,
    },
    // Routines
    BuiltinToolSpec {
        name: "list_routines",
        group: "routines",
        description: "Lists scheduled Oinas Routines.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 460,
    },
    BuiltinToolSpec {
        name: "create_routine",
        group: "routines",
        description: "Creates a new scheduled Oinas Routine.",
        asks: true,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 820,
    },
    BuiltinToolSpec {
        name: "update_routine",
        group: "routines",
        description: "Updates an existing Oinas Routine.",
        asks: true,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 780,
    },
    BuiltinToolSpec {
        name: "delete_routine",
        group: "routines",
        description: "Deletes a scheduled Oinas Routine.",
        asks: true,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 440,
    },
    BuiltinToolSpec {
        name: "run_routine",
        group: "routines",
        description: "Triggers an immediate run of a scheduled Routine.",
        asks: true,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 440,
    },
    // MCP management
    BuiltinToolSpec {
        name: "list_mcp_servers",
        group: "mcp",
        description: "Lists MCP servers installed in Oinas.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 460,
    },
    BuiltinToolSpec {
        name: "read_mcp_server",
        group: "mcp",
        description: "Reads configuration and tools for an installed MCP server.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 480,
    },
    BuiltinToolSpec {
        name: "check_mcp_server",
        group: "mcp",
        description: "Checks connectivity and tool definitions for an MCP server.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 480,
    },
    BuiltinToolSpec {
        name: "add_mcp_server",
        group: "mcp",
        description: "Adds an MCP server from the catalog or configuration.",
        asks: true,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 740,
    },
    BuiltinToolSpec {
        name: "switch_mcp_servers",
        group: "mcp",
        description: "Turns installed MCP servers or individual tools on or off.",
        asks: true,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 720,
    },
    // Bots
    BuiltinToolSpec {
        name: "list_bots",
        group: "bots",
        description: "Lists Oinas Bots across this computer and paired hosts.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 480,
    },
    BuiltinToolSpec {
        name: "get_bot",
        group: "bots",
        description: "Reads a Bot's configuration, grants, and role instructions.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 520,
    },
    BuiltinToolSpec {
        name: "read_bot_work",
        group: "bots",
        description: "Reads a Bot's work ledger and offline pending queue.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 500,
    },
    BuiltinToolSpec {
        name: "request_bot_target_access",
        group: "bots",
        description: "Requests user permission for a Bot to access a project or folder.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 560,
    },
    BuiltinToolSpec {
        name: "register_project",
        group: "bots",
        description: "Proposes registering a local folder as an Oinas sidebar project.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 520,
    },
    BuiltinToolSpec {
        name: "unregister_project",
        group: "bots",
        description: "Proposes removing registered local projects from the sidebar.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 520,
    },
    BuiltinToolSpec {
        name: "handoff_to_bot",
        group: "bots",
        description: "Hands a scoped job to another Oinas Bot.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 660,
    },
    BuiltinToolSpec {
        name: "open_bot_chat",
        group: "bots",
        description: "Opens an independent sibling conversation under the current Bot.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 580,
    },
    BuiltinToolSpec {
        name: "create_bot",
        group: "bots",
        description: "Proposes creating a new long-lived Oinas Bot.",
        asks: true,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 880,
    },
    BuiltinToolSpec {
        name: "update_bot",
        group: "bots",
        description: "Updates an existing Bot's configuration, tools, or grants.",
        asks: true,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 860,
    },
    BuiltinToolSpec {
        name: "delete_bot",
        group: "bots",
        description: "Proposes deleting an Oinas Bot.",
        asks: true,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 460,
    },
    // GenUI
    BuiltinToolSpec {
        name: "render_ui",
        group: "genui",
        description: "Renders an inline interactive widget or offline micro-app in the session.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 1240,
    },
    // SSH (conditional on flags.ssh)
    BuiltinToolSpec {
        name: "ssh_list_servers",
        group: "ssh",
        description: "Lists managed SSH servers and their verification status.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 460,
    },
    BuiltinToolSpec {
        name: "ssh_request_access",
        group: "ssh",
        description: "Requests session-scoped read or exec access to managed SSH servers.",
        asks: true,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 620,
    },
    BuiltinToolSpec {
        name: "ssh_read_file",
        group: "ssh",
        description: "Reads a file or tail lines from an authorized SSH server over SFTP.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 540,
    },
    BuiltinToolSpec {
        name: "ssh_exec",
        group: "ssh",
        description: "Runs a non-interactive command on an authorized SSH server.",
        asks: true,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 680,
    },
    BuiltinToolSpec {
        name: "ssh_list_ports",
        group: "ssh",
        description: "Lists listening TCP ports on an authorized SSH server.",
        asks: false,
        read_only: true,
        locked: false,
        core: false,
        always_load: false,
        bytes: 440,
    },
    BuiltinToolSpec {
        name: "ssh_forward_port",
        group: "ssh",
        description: "Forwards a remote loopback port onto local 127.0.0.1.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 540,
    },
    BuiltinToolSpec {
        name: "ssh_stop_forward",
        group: "ssh",
        description: "Stops an active SSH port forward or lists active forwards.",
        asks: false,
        read_only: false,
        locked: false,
        core: false,
        always_load: false,
        bytes: 420,
    },
];

fn tool_available(spec: &BuiltinToolSpec, flags: &BuiltinFeatureFlags) -> bool {
    match spec.group {
        "computer" => flags.computer,
        "devices" => flags.devices,
        "workflows" => flags.workflows,
        "memory" => flags.memory,
        "ssh" => flags.ssh,
        "marketplace" => {
            if spec.name.starts_with("marketplace_") {
                flags.market
            } else {
                flags.extensions
            }
        }
        _ => true,
    }
}

fn is_tool_disabled(settings: &MarketSettings, spec: &BuiltinToolSpec) -> bool {
    if spec.locked {
        return false;
    }
    settings
        .disabled_builtin_groups
        .iter()
        .any(|g| g == spec.group)
        || settings
            .disabled_builtin_tools
            .iter()
            .any(|t| t == spec.name)
}

/// Computes effective disabled built-in groups (explicitly disabled groups plus
/// any group whose non-locked tools are all individually disabled), matching
/// `ArtifactService::effectiveDisabledGroups()`.
pub(crate) fn effective_disabled_groups(
    settings: &MarketSettings,
    flags: &BuiltinFeatureFlags,
) -> HashSet<String> {
    let mut out: HashSet<String> = settings.disabled_builtin_groups.iter().cloned().collect();
    if !settings.disabled_builtin_tools.is_empty() {
        let disabled_tools: HashSet<&str> = settings
            .disabled_builtin_tools
            .iter()
            .map(String::as_str)
            .collect();
        let mut by_group: HashMap<&str, Vec<&str>> = HashMap::new();
        for spec in BUILTIN_TOOL_SPECS {
            if spec.locked || !tool_available(spec, flags) {
                continue;
            }
            by_group.entry(spec.group).or_default().push(spec.name);
        }
        for (group, names) in by_group {
            if !names.is_empty() && names.iter().copied().all(|n| disabled_tools.contains(n)) {
                out.insert(group.to_owned());
            }
        }
    }
    out
}

/// Projects `WireBuiltinMcp` matching `live-market.ts::projectBuiltinMcp()`.
///
/// Uses `listener_status` verbatim when provided; never fabricates `running: true`.
pub(crate) fn build_builtin_mcp(
    settings: &MarketSettings,
    flags: &BuiltinFeatureFlags,
    listener_status: Option<&MarketListenerStatus>,
) -> Value {
    let mut tools = Vec::new();
    let mut active_count = 0usize;
    for spec in BUILTIN_TOOL_SPECS {
        if !tool_available(spec, flags) {
            continue;
        }
        let off = is_tool_disabled(settings, spec);
        if !off {
            active_count += 1;
        }
        tools.push(json!({
            "name": spec.name,
            "description": spec.description,
            "group": spec.group,
            "asks": spec.asks,
            "off": off,
            "readOnly": spec.read_only,
            "locked": spec.locked,
            "bytes": spec.bytes,
            "alwaysLoad": spec.always_load,
            "core": spec.core,
        }));
    }

    let places = collect_explicit_agent_places(settings);

    let (running, has_error, external_enabled) = match listener_status {
        Some(st) => (
            st.builtin_running,
            st.builtin_has_error,
            st.external_enabled,
        ),
        None => (false, false, settings.external_mcp_enabled),
    };

    json!({
        "name": "kettu",
        "title": "Oinas",
        "running": running,
        "hasError": has_error,
        "toolsCount": tools.len(),
        "activeToolsCount": active_count,
        "tools": tools,
        "places": places,
        "externalEnabled": external_enabled,
        "disabledGroups": settings.disabled_builtin_groups,
        "disabledTools": settings.disabled_builtin_tools,
        "offAgents": settings.kettu_off_agents,
    })
}

/// Reports MCP config places only for agents with explicit `configDir` paths
/// inside `settings.json` (never probing arbitrary user home directories).
fn collect_explicit_agent_places(settings: &MarketSettings) -> Vec<Value> {
    let mut out = Vec::new();
    for agent in &settings.agents {
        let Some(cfg_dir) = agent.config_dir.as_deref() else {
            continue;
        };
        let (rel_file, list_command) = match agent.harness.as_str() {
            "claude-code" => (".claude.json", Some("claude mcp list")),
            "codex" => ("config.toml", Some("codex mcp list")),
            "opencode" => ("opencode.json", None),
            "gemini" => ("settings.json", Some("gemini mcp list")),
            "pi" => ("mcp.json", None),
            "cursor" => ("mcp.json", None),
            "cline" => ("data/settings/cline_mcp_settings.json", None),
            _ => continue,
        };
        let full = Path::new(cfg_dir).join(rel_file);
        let exists = std::fs::symlink_metadata(&full)
            .map(|m| m.is_file())
            .unwrap_or(false);
        out.push(json!({
            "agentId": agent.id,
            "exists": exists,
            "listCommand": list_command,
        }));
    }
    out
}

// ---------------------------------------------------------------------------
// Built-in `kettu-*` Skills (`src/agent-host/guide/topics.ts`)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub(crate) struct BuiltinSkillSpec {
    pub(crate) name: &'static str,
    pub(crate) group: &'static str,
    pub(crate) description: &'static str,
    pub(crate) guide_markdown: &'static str,
}

/// Exact built-in skills shipped by Oinas (`SKILL_SPECS` in `src/agent-host/guide/topics.ts`).
pub(crate) const BUILTIN_SKILL_SPECS: &[BuiltinSkillSpec] = &[
    BuiltinSkillSpec {
        name: "kettu-artifacts",
        group: "artifacts",
        description: "Show the user something to look at or use, such as a report, comparison of options, design draft, prototype, document, slide deck or spreadsheet, as an Oinas artifact instead of a long reply; also change one or answer its comments.",
        guide_markdown: "# Oinas Artifacts\n\nUse `create_artifact`, `update_artifact`, `read_artifact`, and `list_artifacts` to present reports, interactive HTML prototypes, documents, slide decks, or spreadsheets as dedicated Oinas artifacts instead of long replies.\n\nAnswer review feedback with `read_comments`, `reply_comment`, and `resolve_comment`.",
    },
    BuiltinSkillSpec {
        name: "kettu-sessions",
        group: "sessions",
        description: "Hand work to another Oinas session or agent (a review, parallel task, or follow-up), post a non-blocking message to Inbox with post_inbox, or ask the user to pick between 2-4 visual options with request_decision. Load after a substantial change too, to offer a review.",
        guide_markdown: "# Oinas Sessions\n\nUse `list_targets`, `list_agents`, `start_session`, `send_message`, `get_session`, and `read_session_history` to delegate reviews, parallel tasks, or follow-ups to another Oinas session.\n\nUse `post_inbox` for non-blocking updates and `request_decision` when asking the user to pick between 2-4 visual options.",
    },
    BuiltinSkillSpec {
        name: "kettu-workflows",
        group: "workflows",
        description: "Write an Oinas workflow for the user, or run a step of a task that Oinas runs through a workflow.",
        guide_markdown: "# Oinas Workflows\n\nUse `list_workflows`, `get_workflow`, `suggest_workflow`, and `create_workflow` to discover, draft, and run multi-step workflows with explicit user review pauses.",
    },
    BuiltinSkillSpec {
        name: "kettu-browser",
        group: "browser",
        description: "Load on demand to verify changes that affect visible UI rendering or user interaction in a web page or web app in Oinas's browser (project instructions like AGENTS.md or user preferences take precedence), reproduce a web app bug, or open a page the user asks for.",
        guide_markdown: "# Oinas Browser\n\nUse `browser_navigate`, `browser_snapshot`, `browser_click`, `browser_type`, `browser_take_screenshot`, `browser_console_messages`, and `browser_network_requests` to verify visible UI changes or reproduce web issues in Oinas's visible browser.",
    },
    BuiltinSkillSpec {
        name: "kettu-devices",
        group: "devices",
        description: "Run and check a phone app on an iOS or Android simulator, emulator or device through Oinas, when building or debugging a mobile app.",
        guide_markdown: "# Oinas Mobile Devices\n\nUse `device_list`, `device_open`, `device_snapshot`, `device_tap`, `device_screenshot`, and `device_logs` to build, inspect, and verify mobile apps on simulators, emulators, and connected phones.",
    },
    BuiltinSkillSpec {
        name: "kettu-terminals",
        group: "terminal",
        description: "Run a dev server, a long command, or one that asks for a password or input in a terminal the user sees, then read or type into it; or pick up a terminal the user opened, read what happened there and carry on.",
        guide_markdown: "# Oinas Terminals\n\nUse `terminal_run`, `terminal_read`, `terminal_wait`, `terminal_input`, `terminal_list`, and `terminal_stop` for dev servers, watchers, long-running commands, or interactive prompts the user should see.",
    },
    BuiltinSkillSpec {
        name: "kettu-computer-use",
        group: "computer",
        description: "Operate desktop apps on the user's computer, only when the user asks you to.",
        guide_markdown: "# Oinas Computer Use\n\nUse `computer_*` tools only when the user explicitly asks to inspect or operate desktop applications. Oinas, System Settings, password managers, terminals, and browsers remain protected.",
    },
    BuiltinSkillSpec {
        name: "kettu-marketplace",
        group: "marketplace",
        description: "Search, list, install or toggle Kettu Marketplace extensions (skills, themes) when the user asks.",
        guide_markdown: "# Oinas Marketplace\n\nUse `search_marketplace`, `list_extensions`, `install_extension`, and `switch_extension` to browse, install, or toggle skills and themes when the user asks.",
    },
    BuiltinSkillSpec {
        name: "kettu-settings",
        group: "settings",
        description: "Find an Oinas setting the user asks about and take them to it, or change Oinas's settings when the user asks you to.",
        guide_markdown: "# Oinas Settings\n\nUse `find_settings`, `open_settings`, and `change_settings` to locate, open, or update Oinas settings when the user asks.",
    },
    BuiltinSkillSpec {
        name: "kettu-routines",
        group: "routines",
        description: "Set up, change, run or remove an Oinas Routine, a prompt that runs on a schedule, when the user asks for something to run regularly or later.",
        guide_markdown: "# Oinas Routines\n\nUse `list_routines`, `create_routine`, `update_routine`, `delete_routine`, and `run_routine` to manage scheduled prompts in Oinas.",
    },
    BuiltinSkillSpec {
        name: "kettu-mcp",
        group: "mcp",
        description: "Add an MCP server to Oinas, turn one on or off for an agent, a project or a tool, or find out why one does not work, when the user asks.",
        guide_markdown: "# Oinas MCP Servers\n\nUse `list_mcp_servers`, `read_mcp_server`, `check_mcp_server`, `add_mcp_server`, and `switch_mcp_servers` to inspect, diagnose, add, or toggle MCP servers in Oinas's library.",
    },
    BuiltinSkillSpec {
        name: "kettu-bots",
        group: "bots",
        description: "List, dispatch work through, or propose creating, updating or deleting an Oinas Bot, a long-lived role that coordinates sessions across paired computers.",
        guide_markdown: "# Oinas Bots\n\nUse `list_bots`, `get_bot`, `read_bot_work`, `handoff_to_bot`, `create_bot`, `update_bot`, and `delete_bot` to discover and coordinate long-lived Oinas Bots across granted projects and paired hosts.",
    },
    BuiltinSkillSpec {
        name: "kettu-genui",
        group: "genui",
        description: "Use render_ui only when a turn genuinely needs a blocking interactive control or an in-place updating widget (live configurator, calculator, filterable table), or save_card when the user asks to save a reply card. Prefer plain Markdown or built-in ui blocks for ordinary replies.",
        guide_markdown: "# Oinas GenUI\n\nDefault to plain Markdown. Use `render_ui` sparingly when a turn genuinely needs a blocking interactive configurator, calculator, filterable table, or sandboxed offline HTML micro-app.",
    },
    BuiltinSkillSpec {
        name: "kettu-ssh",
        group: "ssh",
        description: "Use when inspecting logs or running commands on remote SSH servers managed by Oinas. Prefer ssh_* tools over invoking host ssh in a local shell.",
        guide_markdown: "# Managed SSH Servers\n\nUse `ssh_list_servers`, `ssh_request_access`, `ssh_read_file`, `ssh_exec`, `ssh_list_ports`, `ssh_forward_port`, and `ssh_stop_forward` for managed remote SSH servers with Keychain-isolated credentials.",
    },
];

fn skill_feature_enabled(spec: &BuiltinSkillSpec, flags: &BuiltinFeatureFlags) -> bool {
    match spec.name {
        "kettu-workflows" => flags.workflows,
        "kettu-devices" => flags.devices,
        "kettu-computer-use" => flags.computer,
        "kettu-marketplace" => flags.market || flags.extensions,
        "kettu-ssh" => flags.ssh,
        _ => true,
    }
}

fn builtin_skill_description(spec: &BuiltinSkillSpec, flags: &BuiltinFeatureFlags) -> &'static str {
    match spec.name {
        "kettu-workflows" if flags.suggest => {
            "Load before you read code or build when the work spans several platforms or modules, such as the same change on web and mobile, or when the user wants work carried through stages, even stages they spell out for you. Suggest an Oinas workflow from the user's library or the Kettu Marketplace, or write one. Also to write a workflow or run a workflow step."
        }
        "kettu-marketplace" if flags.extensions && flags.market => {
            "Search, list, install, toggle or publish Kettu Marketplace extensions (skills, themes, workflows, MCP) when the user asks."
        }
        "kettu-marketplace" if flags.market => {
            "Publish a skill, MCP server or workflow to the Kettu Marketplace, or manage what the user published."
        }
        _ => spec.description,
    }
}

/// Projects active built-in skills as `WireBuiltinSkill[]` matching
/// `live-market.ts::projectBuiltinSkill()` and `live-market-skills.ts::projectBuiltinSkills()`.
pub(crate) fn builtin_skills_wire(
    settings: &MarketSettings,
    flags: &BuiltinFeatureFlags,
) -> Vec<Value> {
    let eff_disabled_groups = effective_disabled_groups(settings, flags);
    let disabled_skills: HashSet<&str> = settings
        .disabled_builtin_skills
        .iter()
        .map(String::as_str)
        .collect();

    let mut out = Vec::new();
    for spec in BUILTIN_SKILL_SPECS {
        if !skill_feature_enabled(spec, flags) {
            continue;
        }
        let disabled_by_group = eff_disabled_groups.contains(spec.group);
        let enabled = !disabled_by_group && !disabled_skills.contains(spec.name);
        let title_raw = sanitize_market_text(&display_title(spec.name), MAX_TITLE_CHARS);
        let title = if title_raw.is_empty() {
            spec.name.to_owned()
        } else {
            title_raw
        };
        let desc = sanitize_market_text(builtin_skill_description(spec, flags), MAX_DESC_CHARS);
        out.push(json!({
            "name": spec.name,
            "title": title,
            "description": desc,
            "enabled": enabled,
            "group": spec.group,
            "disabledByGroup": disabled_by_group,
        }));
    }
    out
}

pub(crate) struct ResolvedBuiltinSkill {
    pub(crate) wire: Value,
    pub(crate) tree: SkillTree,
}

/// Resolves an active built-in `kettu-*` skill's metadata and `SKILL.md` file tree.
///
/// Prefers the real on-disk materialized skill directory under
/// `<profile>/marketplace/kettu-skills/<hash>/<name>/` when present, falling back
/// to the vetted built-in skill definition when the profile has not materialized
/// `kettu-skills` yet.
pub(crate) fn resolve_builtin_skill(
    profile: &Path,
    settings: &MarketSettings,
    flags: &BuiltinFeatureFlags,
    name: &str,
) -> Result<Option<ResolvedBuiltinSkill>, &'static str> {
    let Some(spec) = BUILTIN_SKILL_SPECS
        .iter()
        .find(|s| s.name == name && skill_feature_enabled(s, flags))
    else {
        return Ok(None);
    };

    let eff_disabled_groups = effective_disabled_groups(settings, flags);
    let disabled_by_group = eff_disabled_groups.contains(spec.group);
    let enabled = !disabled_by_group
        && !settings
            .disabled_builtin_skills
            .iter()
            .any(|s| s == spec.name);
    let description = builtin_skill_description(spec, flags);
    let title_raw = sanitize_market_text(&display_title(spec.name), MAX_TITLE_CHARS);
    let title = if title_raw.is_empty() {
        spec.name.to_owned()
    } else {
        title_raw
    };

    let wire = json!({
        "name": spec.name,
        "title": title,
        "description": sanitize_market_text(description, MAX_DESC_CHARS),
        "enabled": enabled,
        "group": spec.group,
        "disabledByGroup": disabled_by_group,
    });

    if let Some(disk_tree) = read_latest_kettu_skill_tree(profile, name)? {
        return Ok(Some(ResolvedBuiltinSkill {
            wire,
            tree: disk_tree,
        }));
    }

    let front_desc = serde_json::to_string(description).unwrap_or_else(|_| "\"\"".to_owned());
    let skill_md = format!(
        "---\nname: {}\ndescription: {}\n---\n\n{}\n",
        spec.name, front_desc, spec.guide_markdown
    );
    let files = vec![SkillFileEntry {
        path: "SKILL.md".to_owned(),
        size: skill_md.len() as u64,
    }];
    let tree = SkillTree {
        name: spec.name.to_owned(),
        description: description.to_owned(),
        skill_md,
        files,
        truncated: false,
    };
    Ok(Some(ResolvedBuiltinSkill { wire, tree }))
}

// ---------------------------------------------------------------------------
// `editBuiltin` for `"group"`, `"tool"`, `"preset"` (`live-builtin-edits.ts`)
// ---------------------------------------------------------------------------

const PRESET_CODING_GROUPS: &[&str] = &[
    "artifacts",
    "devices",
    "computer",
    "bots",
    "routines",
    "marketplace",
    "settings",
    "mcp",
    "reports",
    "genui",
    "sessions",
    "workflows",
];

const PRESET_MINIMAL_GROUPS: &[&str] = &[
    "artifacts",
    "genui",
    "sessions",
    "browser",
    "devices",
    "terminal",
    "workflows",
    "bots",
    "routines",
    "mcp",
    "settings",
    "marketplace",
    "computer",
    "ssh",
    "reports",
];

/// Applies `editBuiltin` for `"group"`, `"tool"`, and `"preset"` atomically to
/// `<profile>/settings.json`, matching `live-builtin-edits.ts` and `src/shared/kettu-builtin.ts`.
pub(crate) fn apply_builtin_mcp_edit(
    profile: &Path,
    settings: &MarketSettings,
    flags: &BuiltinFeatureFlags,
    op: &str,
    data: &Map<String, Value>,
) -> Result<(Value, Option<Value>), &'static str> {
    let mut groups: BTreeMap<&'static str, Vec<&'static str>> = BTreeMap::new();
    for spec in BUILTIN_TOOL_SPECS {
        if spec.locked || !tool_available(spec, flags) || !is_kettu_builtin_group(spec.group) {
            continue;
        }
        groups.entry(spec.group).or_default().push(spec.name);
    }
    if groups.is_empty() {
        return Err("conflict");
    }

    let cur_groups: HashSet<&str> = settings
        .disabled_builtin_groups
        .iter()
        .map(String::as_str)
        .collect();
    let cur_tools: HashSet<&str> = settings
        .disabled_builtin_tools
        .iter()
        .map(String::as_str)
        .collect();

    let (next_groups, next_tools): (Vec<String>, Vec<String>) = match op {
        "preset" => {
            let preset = data
                .get("preset")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            let target: &[&str] = match preset {
                "full" => &[],
                "coding" => PRESET_CODING_GROUPS,
                "minimal" => PRESET_MINIMAL_GROUPS,
                _ => return Err("invalid_request"),
            };
            let mut next_g: HashSet<String> = target
                .iter()
                .copied()
                .filter(|g| groups.contains_key(*g))
                .map(ToOwned::to_owned)
                .collect();
            // Preserve disabled groups outside this host's available capability set.
            for g in &settings.disabled_builtin_groups {
                if !groups.contains_key(g.as_str()) {
                    next_g.insert(g.clone());
                }
            }
            let avail_names: HashSet<&str> = groups.values().flatten().copied().collect();
            let mut next_t: Vec<String> = settings
                .disabled_builtin_tools
                .iter()
                .filter(|n| !avail_names.contains(n.as_str()))
                .cloned()
                .collect();
            next_t.sort();
            next_t.dedup();
            let ordered_g: Vec<String> = KETTU_BUILTIN_GROUPS
                .iter()
                .copied()
                .filter(|g| next_g.contains(*g))
                .map(ToOwned::to_owned)
                .collect();
            (ordered_g, next_t)
        }
        "group" => {
            let group = data
                .get("group")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            let enabled = data
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or("invalid_request")?;
            let Some(group_tools) = groups.get(group) else {
                return Err("operation_restricted");
            };
            let mut next_g: HashSet<&str> = cur_groups;
            let mut next_t: HashSet<&str> = cur_tools;
            if !enabled {
                next_g.insert(group);
            } else {
                next_g.remove(group);
                let active_count = group_tools
                    .iter()
                    .copied()
                    .filter(|n| !next_t.contains(*n))
                    .count();
                if !group_tools.is_empty() && active_count == 0 {
                    for &name in group_tools {
                        next_t.remove(name);
                    }
                }
            }
            let ordered_g: Vec<String> = KETTU_BUILTIN_GROUPS
                .iter()
                .copied()
                .filter(|g| next_g.contains(*g))
                .map(ToOwned::to_owned)
                .collect();
            let mut ordered_t: Vec<String> = next_t.into_iter().map(ToOwned::to_owned).collect();
            ordered_t.sort();
            (ordered_g, ordered_t)
        }
        "tool" => {
            let group = data
                .get("group")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            let tool_name = data
                .get("name")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            let enabled = data
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or("invalid_request")?;
            let Some(group_tools) = groups.get(group) else {
                return Err("operation_restricted");
            };
            if !group_tools.iter().any(|&n| n == tool_name) {
                return Err("operation_restricted");
            }
            let mut next_g: HashSet<&str> = cur_groups;
            let mut next_t: HashSet<&str> = cur_tools;
            if enabled {
                if next_g.contains(group) {
                    next_g.remove(group);
                    for &name in group_tools {
                        if name == tool_name {
                            next_t.remove(name);
                        } else {
                            next_t.insert(name);
                        }
                    }
                } else {
                    next_t.remove(tool_name);
                }
            } else if !next_g.contains(group) {
                next_t.insert(tool_name);
                let remaining = group_tools
                    .iter()
                    .copied()
                    .filter(|n| !next_t.contains(*n))
                    .count();
                if !group_tools.is_empty() && remaining == 0 {
                    next_g.insert(group);
                    for &name in group_tools {
                        next_t.remove(name);
                    }
                }
            }
            let ordered_g: Vec<String> = KETTU_BUILTIN_GROUPS
                .iter()
                .copied()
                .filter(|g| next_g.contains(*g))
                .map(ToOwned::to_owned)
                .collect();
            let mut ordered_t: Vec<String> = next_t.into_iter().map(ToOwned::to_owned).collect();
            ordered_t.sort();
            (ordered_g, ordered_t)
        }
        _ => return Err("invalid_request"),
    };

    let mut next_raw = prepare_settings_for_write(profile, settings)?;
    let mcp = next_raw
        .entry("mcp".to_owned())
        .or_insert_with(|| json!({ "kettu": {} }));
    let mcp_obj = mcp.as_object_mut().ok_or(NEEDS_HOST)?;
    let kettu = mcp_obj
        .entry("kettu".to_owned())
        .or_insert_with(|| json!({}));
    let kettu_obj = kettu.as_object_mut().ok_or(NEEDS_HOST)?;
    kettu_obj.insert("disabledGroups".to_owned(), json!(next_groups));
    kettu_obj.insert("disabledTools".to_owned(), json!(next_tools));

    let next_val = Value::Object(next_raw);
    write_settings_json(profile, &next_val)?;
    Ok((json!({ "changed": true }), Some(next_val)))
}

// ---------------------------------------------------------------------------
// `builtinAgents` (`live-market.ts::loadBuiltinAgents`)
// ---------------------------------------------------------------------------

/// Lists installed real agents eligible for Oinas's built-in MCP server using
/// the existing `crate::desktop::agents::agents()` discovery API.
pub(crate) fn handle_builtin_agents(
    profile: &Path,
    settings: &MarketSettings,
) -> Result<Value, &'static str> {
    let raw_val = Value::Object(settings.raw_obj.clone());
    let frame = crate::desktop::agents::agents(profile, &raw_val)?;
    let off_set: HashSet<&str> = settings
        .kettu_off_agents
        .iter()
        .map(String::as_str)
        .collect();

    let mut agents = Vec::new();
    if let Some(list) = frame.get("agents").and_then(Value::as_array) {
        for entry in list {
            let Some(obj) = entry.as_object() else {
                continue;
            };
            let Some(id) = obj.get("id").and_then(Value::as_str) else {
                continue;
            };
            if !is_real_agent(id) {
                continue;
            }
            let state = obj
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("missing");
            if state == "missing" || state == "unavailable" {
                continue;
            }
            let name_raw = obj.get("name").and_then(Value::as_str).unwrap_or(id);
            let name_clean = sanitize_market_text(name_raw, 80);
            let name = if name_clean.is_empty() {
                id.to_owned()
            } else {
                name_clean
            };
            let runs = !off_set.contains(id);
            let mcp_http = harness_supports_mcp_http(id);
            agents.push(json!({
                "id": id,
                "name": name,
                "runs": runs,
                "active": Value::Null,
                "mcpHttp": mcp_http,
            }));
        }
    }

    Ok(json!({
        "action": "builtinAgents",
        "agents": agents,
        "offAgents": settings.kettu_off_agents,
    }))
}

fn harness_supports_mcp_http(agent_id: &str) -> bool {
    !matches!(harness_of(agent_id), "external" | "fake-agent")
}
