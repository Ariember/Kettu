mod access;
mod agents_page;
mod catalog;
mod client_pages;
pub(crate) mod controls;
mod host_pages;
mod local;
mod memory;
mod providers;
mod roles;
mod shortcuts_page;

use gpui::{
    AnyElement, BoxShadow, Context, Div, Entity, FocusHandle, Focusable, FontWeight, ScrollHandle,
    Subscription, Window, div, prelude::*, px,
};
use gpui_component::input::{Input, InputEvent, InputState};

use crate::{
    Workbench,
    ui::{SCROLLBAR_WIDTH, Theme, col, icon, row, scrollbar},
};

use catalog::{
    ALL_SECTIONS, APP_SECTIONS, CLIENT_SECTIONS, HOST_SECTIONS, SearchResults, search_catalog,
};
pub(crate) use catalog::{SectionId, SubPage};
use controls::{RowState, card, empty_state_card, ghost_btn, page_header};
pub(crate) use shortcuts_page::{SHORTCUT_DEFS, combo_to_caps};
use shortcuts_page::{ShortcutsState, render_shortcuts_page};

pub(crate) fn live_shortcut(action: &str) -> bool {
    action != "toggleWindow"
}

pub(crate) const fn host_os_mark() -> &'static str {
    if cfg!(target_os = "macos") {
        "AppleMark"
    } else if cfg!(target_os = "linux") {
        "LinuxMark"
    } else {
        "WindowsMark"
    }
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum LanguagePref {
    #[default]
    #[serde(rename = "system")]
    System,
    #[serde(rename = "en")]
    English,
    #[serde(rename = "zh-CN")]
    Chinese,
}

impl LanguagePref {
    fn system_is_zh() -> bool {
        sys_locale::get_locale().is_some_and(|s| s.to_ascii_lowercase().starts_with("zh"))
    }

    pub(crate) fn is_zh(self, system_zh: bool) -> bool {
        match self {
            Self::System => system_zh,
            Self::English => false,
            Self::Chinese => true,
        }
    }

    fn label(self, system_label: &str) -> &str {
        match self {
            Self::System => system_label,
            Self::English => "English",
            Self::Chinese => "简体中文",
        }
    }
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ColorMode {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum FontScale {
    Small,
    #[default]
    Default,
    Large,
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub(crate) enum EffortStyle {
    #[default]
    Dial,
    Vernier,
    Spectrum,
    Wave,
    Classic,
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub(crate) enum EffortLevel {
    Low,
    Medium,
    #[default]
    High,
    Max,
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub(crate) enum TokenUnit {
    #[default]
    Compact,
    Kmb,
    Exact,
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub(crate) enum ProxyMode {
    #[default]
    System,
    Direct,
    Custom,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) enum LightModelPref {
    #[default]
    Small,
    Session,
    Pinned {
        agent_id: String,
        model: String,
    },
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) enum ThinkingModelPref {
    #[default]
    Follow,
    Pinned {
        agent_id: String,
        model: String,
    },
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub(crate) enum IdleReleaseMode {
    #[default]
    Auto,
    Custom,
    Never,
}

#[derive(Clone, Debug)]
pub(crate) struct PreviewAgentProfile {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) harness_id: &'static str,
    pub(crate) harness_name: &'static str,
    pub(crate) version: &'static str,
    pub(crate) is_default: bool,
    pub(crate) disabled: bool,
    pub(crate) color: Option<&'static str>,
    pub(crate) account_email: Option<&'static str>,
    pub(crate) account_label: Option<&'static str>,
    pub(crate) account_tier: Option<&'static str>,
    pub(crate) account_kind: &'static str,
    pub(crate) reports_limits: bool,
    pub(crate) primary_window: Option<(&'static str, f64, u8)>,
    pub(crate) model_idx: usize,
    pub(crate) start_mode: Option<String>,
    pub(crate) autocompact_pct: u8,
}

pub(crate) fn normalize_title_constraints(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_space = true;
    for ch in raw.chars() {
        let mapped = if matches!(ch, '\r' | '\n' | '\t' | '\u{2028}' | '\u{2029}') {
            ' '
        } else if ch.is_control() {
            continue;
        } else {
            ch
        };
        if mapped.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            if out.chars().count() >= 500 {
                break;
            }
            out.push(mapped);
            prev_space = false;
        }
    }
    out.trim().to_owned()
}

pub(crate) fn parse_started_limit(raw: &str) -> Result<Option<u16>, ()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if !trimmed.chars().all(|c| c.is_ascii_digit()) {
        return Err(());
    }
    match trimmed.parse::<u16>() {
        Ok(v) if (1..=100).contains(&v) => Ok(Some(v)),
        _ => Err(()),
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct InputCommit {
    pub(crate) changed: bool,
    normalized: bool,
    pub(crate) uncommitted: bool,
}

impl InputCommit {
    pub(crate) const fn uncommitted() -> Self {
        Self {
            changed: false,
            normalized: false,
            uncommitted: true,
        }
    }

    fn merge(&mut self, other: Self) {
        self.changed |= other.changed;
        self.normalized |= other.normalized;
        self.uncommitted |= other.uncommitted;
    }
}

fn apply_title_rule_edit(
    current: &mut String,
    raw: &str,
    composing: bool,
) -> (Option<String>, InputCommit) {
    if composing {
        return (None, InputCommit::uncommitted());
    }
    let clean = normalize_title_constraints(raw);
    let changed = *current != clean;
    if changed {
        *current = clean.clone();
    }
    let display = (raw != clean).then_some(clean);
    let normalized = display.is_some();
    (
        display,
        InputCommit {
            changed,
            normalized,
            uncommitted: false,
        },
    )
}

fn apply_started_limit_edit(
    current: &mut Option<u16>,
    invalid: &mut bool,
    raw: &str,
    composing: bool,
) -> (Option<String>, InputCommit) {
    if composing {
        return (None, InputCommit::uncommitted());
    }
    match parse_started_limit(raw) {
        Ok(parsed) => {
            let invalid_cleared = std::mem::replace(invalid, false);
            let changed = *current != parsed;
            if changed {
                *current = parsed;
            }
            let shown = parsed.map(|v| v.to_string()).unwrap_or_default();
            let display = (raw != shown).then_some(shown);
            let normalized = display.is_some() || invalid_cleared;
            (
                display,
                InputCommit {
                    changed,
                    normalized,
                    uncommitted: false,
                },
            )
        }
        Err(()) => {
            let marked_invalid = !std::mem::replace(invalid, true);
            (
                None,
                InputCommit {
                    changed: false,
                    normalized: marked_invalid,
                    uncommitted: true,
                },
            )
        }
    }
}

pub(crate) struct Settings {
    pub(crate) section: SectionId,
    pub(crate) subpage: Option<SubPage>,
    pub(crate) open_menu: Option<&'static str>,
    pub(crate) host_picker_open: bool,
    flashed_row: Option<&'static str>,
    reveal_scroll: Option<ScrollHandle>,
    flash_timer: Option<gpui::Task<()>>,
    pub(crate) narrow_page: bool,
    nav_scroll: ScrollHandle,
    pub(crate) scroll_epoch: usize,

    search_input: Option<Entity<InputState>>,
    _search_sub: Option<Subscription>,
    search_text: String,
    active_nav_focus: Option<FocusHandle>,
    host_picker_focus: Option<FocusHandle>,
    pub(crate) title_rule_input: Option<Entity<InputState>>,
    _title_rule_sub: Option<Subscription>,
    pub(crate) started_working_input: Option<Entity<InputState>>,
    _started_working_sub: Option<Subscription>,
    pub(crate) started_reports_input: Option<Entity<InputState>>,
    _started_reports_sub: Option<Subscription>,
    pub(crate) started_unarchived_input: Option<Entity<InputState>>,
    _started_unarchived_sub: Option<Subscription>,
    pub(crate) started_invalid: [bool; 3],
    pub(crate) agent_name_input: Option<Entity<InputState>>,
    pub(crate) add_agent_open: bool,
    pub(crate) add_agent_harness_idx: usize,
    pub(crate) add_agent_use_default: bool,
    pub(crate) add_agent_color: &'static str,
    pub(crate) add_agent_error: Option<String>,
    pub(crate) rename_agent_open: bool,
    pub(crate) confirm_remove_agent: bool,
    proxy_url_input: Option<Entity<InputState>>,
    proxy_bypass_input: Option<Entity<InputState>>,
    inputs_locale_zh: Option<bool>,

    pub(crate) language: LanguagePref,
    pub(crate) color_mode: ColorMode,
    pub(crate) last_theme_dark: Option<bool>,
    pub(crate) last_theme_zh: Option<bool>,
    pub(crate) always_reduce_motion: bool,
    pub(crate) launch_at_login: bool,
    pub(crate) restore_last_session: bool,
    pub(crate) auto_resume_after_update: bool,
    pub(crate) keep_in_tray: bool,
    pub(crate) confirm_quit: bool,

    pub(crate) effort_style: EffortStyle,
    pub(crate) effort_preview: EffortLevel,
    pub(crate) effort_ambient_glow: bool,
    pub(crate) app_icon_style: usize,
    pub(crate) tray_icon_visible: bool,
    pub(crate) tray_icon_style: usize,
    pub(crate) zoom_pct: u16,
    pub(crate) text_scale: FontScale,
    pub(crate) code_scale: FontScale,
    pub(crate) ui_font_idx: usize,
    pub(crate) prose_font_idx: usize,
    pub(crate) code_font_idx: usize,
    pub(crate) toolbar_items: [bool; 8],
    pub(crate) hover_open_sidebar: bool,
    pub(crate) auto_follow_turns: bool,
    pub(crate) collapse_empty_panel: bool,
    pub(crate) sidebar_pins_global: bool,
    pub(crate) sidebar_pages: [bool; 7],

    pub(crate) send_with_enter: bool,
    pub(crate) queue_while_running: bool,
    pub(crate) restore_cancelled_prompt: bool,
    pub(crate) restore_cancelled_attachments: bool,
    pub(crate) new_session_list: usize,
    pub(crate) guided_questions: bool,
    pub(crate) thinking_mode: usize,
    pub(crate) auto_expand_tools: bool,
    pub(crate) auto_expand_tools_mode: usize,
    pub(crate) auto_expand_depth: usize,
    pub(crate) collapse_after_turn: bool,
    pub(crate) outline_summaries: bool,
    pub(crate) web_link_previews: bool,
    pub(crate) prompt_cache_drop_notice: bool,
    pub(crate) prompt_cache_notices: bool,
    pub(crate) conversation_width: usize,
    pub(crate) wrap_code_blocks: bool,
    pub(crate) expand_long_code_blocks: bool,
    pub(crate) board_placement_floating: bool,
    pub(crate) auto_hide_floating_board: bool,
    pub(crate) new_session_board: usize,

    pub(crate) test_notifications_sent: usize,
    pub(crate) notify_turn_done: bool,
    pub(crate) notify_permission: bool,
    pub(crate) notify_routines: bool,
    pub(crate) notify_failure: bool,
    pub(crate) notify_bot_work: bool,
    pub(crate) notify_updates: bool,
    pub(crate) notify_plan_limits: bool,
    pub(crate) notify_sound: bool,
    pub(crate) notify_sound_always: bool,
    pub(crate) notify_sound_preset: usize,
    pub(crate) dock_badge: bool,

    pub(crate) shortcuts: ShortcutsState,

    pub(crate) use_kettu_cloud: bool,
    pub(crate) sync_core_domains: [bool; 12],
    pub(crate) sync_optional_domains: [bool; 4],
    pub(crate) sync_auto_trust_handoff: bool,
    pub(crate) sync_executable_gate: bool,
    pub(crate) browser_builtin: bool,
    pub(crate) browser_engine_mode: usize,
    pub(crate) browser_isolate_projects: bool,
    pub(crate) browser_idle_idx: usize,
    pub(crate) browser_open_links_in: usize,
    pub(crate) browser_confirm_links: bool,
    pub(crate) confirm_clear_browser: bool,

    pub(crate) remote_access: bool,
    pub(crate) remote_prevent_sleep: usize,
    pub(crate) remote_direct: bool,
    pub(crate) remote_direct_web: bool,
    pub(crate) remote_allow_forwards: bool,
    pub(crate) remote_allow_lan_forwards: bool,
    pub(crate) remote_inbox_confirm: bool,
    pub(crate) remote_discoverable: bool,
    pub(crate) remote_relay_push: bool,
    pub(crate) remote_this_computer_name_mode: usize,
    pub(crate) default_agent_id: Option<String>,
    pub(crate) preview_agents: Vec<PreviewAgentProfile>,
    pub(crate) auto_session_titles: bool,
    pub(crate) prompt_suggestions: bool,
    pub(crate) light_model: LightModelPref,
    pub(crate) localize_upstream_titles: bool,
    pub(crate) session_title_constraints: String,
    pub(crate) thinking_translation_model: ThinkingModelPref,
    pub(crate) plan_limit_fallback: bool,
    pub(crate) auto_switch_account_on_limit: bool,
    pub(crate) auto_archive_finished_sessions: bool,
    pub(crate) idle_release: IdleReleaseMode,
    pub(crate) idle_out_of_view: u16,
    pub(crate) idle_in_view: u16,
    pub(crate) idle_limit: Option<u8>,
    pub(crate) started_working: Option<u16>,
    pub(crate) started_reports: Option<u16>,
    pub(crate) started_unarchived: Option<u16>,
    pub(crate) custom_roles: Vec<(String, String, String, String)>,
    pub(crate) harness_enabled: [bool; 6],
    pub(crate) memory_enabled: bool,
    pub(crate) bot_memory_enabled: bool,
    pub(crate) workflows_enabled: bool,
    pub(crate) workflows_suggest: bool,
    pub(crate) workflows_max_steps: u8,
    pub(crate) workflows_default_step_agent: usize,
    pub(crate) workflows_auto_agents: [bool; 3],
    pub(crate) bot_concurrency: u8,
    pub(crate) bot_handoff_blocked: bool,
    pub(crate) bot_auto_archive: bool,
    pub(crate) git_background_fetch: bool,
    pub(crate) new_session_workspace: usize,
    pub(crate) autofix_max_failures: u8,
    pub(crate) terminal_shell_idx: usize,
    pub(crate) terminal_font_idx: usize,
    pub(crate) terminal_font_size: u8,
    pub(crate) terminal_ctrl_c_copy: bool,
    pub(crate) ssh_enabled: bool,
    pub(crate) strict_command_guard: bool,
    pub(crate) computer_use_enabled: bool,
    pub(crate) computer_use_remote_agent: bool,
    pub(crate) computer_use_pause_on_use: bool,
    pub(crate) agent_passwords: bool,
    pub(crate) artifacts_builtin_mcp: bool,
    pub(crate) artifacts_mirror_workspace: bool,
    pub(crate) artifacts_auto_publish: bool,
    pub(crate) usage_local_scan: bool,
    pub(crate) usage_sidebar_mode: usize,
    pub(crate) usage_show_left: bool,
    pub(crate) usage_composer_pills: [bool; 5],
    pub(crate) usage_token_unit: TokenUnit,
    pub(crate) usage_record_cleared: bool,
    pub(crate) confirm_clear_usage: bool,
    pub(crate) usage_sync_count: usize,
    pub(crate) scratch_cleared: bool,
    pub(crate) proxy_mode: ProxyMode,
    pub(crate) browser_proxy_mode: usize,
    pub(crate) record_steps_active: bool,
    pub(crate) detailed_diagnostics: bool,
    pub(crate) debug_mode: bool,
    pub(crate) beta_channel: bool,
    pub(crate) auto_download_updates: bool,
    pub(crate) update_mirror: bool,
    pub(crate) auto_update_extensions: bool,
    pub(crate) update_checks_run: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            section: SectionId::General,
            subpage: None,
            open_menu: None,
            host_picker_open: false,
            flashed_row: None,
            reveal_scroll: None,
            flash_timer: None,
            narrow_page: false,
            nav_scroll: ScrollHandle::new(),
            scroll_epoch: 0,

            search_input: None,
            _search_sub: None,
            search_text: String::new(),
            active_nav_focus: None,
            host_picker_focus: None,
            title_rule_input: None,
            _title_rule_sub: None,
            started_working_input: None,
            _started_working_sub: None,
            started_reports_input: None,
            _started_reports_sub: None,
            started_unarchived_input: None,
            _started_unarchived_sub: None,
            started_invalid: [false; 3],
            agent_name_input: None,
            add_agent_open: false,
            add_agent_harness_idx: 0,
            add_agent_use_default: false,
            add_agent_color: "teal",
            add_agent_error: None,
            rename_agent_open: false,
            confirm_remove_agent: false,
            proxy_url_input: None,
            proxy_bypass_input: None,
            inputs_locale_zh: None,

            language: LanguagePref::System,
            color_mode: ColorMode::System,
            last_theme_dark: None,
            last_theme_zh: None,
            always_reduce_motion: false,
            launch_at_login: false,
            restore_last_session: true,
            auto_resume_after_update: true,
            keep_in_tray: false,
            confirm_quit: true,

            effort_style: EffortStyle::Dial,
            effort_preview: EffortLevel::High,
            effort_ambient_glow: false,
            app_icon_style: 0,
            tray_icon_visible: true,
            tray_icon_style: 0,
            zoom_pct: 100,
            text_scale: FontScale::Default,
            code_scale: FontScale::Default,
            ui_font_idx: 0,
            prose_font_idx: 0,
            code_font_idx: 0,
            toolbar_items: [true; 8],
            hover_open_sidebar: true,
            auto_follow_turns: true,
            collapse_empty_panel: false,
            sidebar_pins_global: false,
            sidebar_pages: [true; 7],

            send_with_enter: true,
            queue_while_running: true,
            restore_cancelled_prompt: false,
            restore_cancelled_attachments: false,
            new_session_list: 0,
            guided_questions: false,
            thinking_mode: 2,
            auto_expand_tools: false,
            auto_expand_tools_mode: 0,
            auto_expand_depth: 0,
            collapse_after_turn: false,
            outline_summaries: true,
            web_link_previews: true,
            prompt_cache_drop_notice: false,
            prompt_cache_notices: true,
            conversation_width: 1,
            wrap_code_blocks: false,
            expand_long_code_blocks: false,
            board_placement_floating: true,
            auto_hide_floating_board: true,
            new_session_board: 0,

            test_notifications_sent: 0,
            notify_turn_done: true,
            notify_permission: true,
            notify_routines: true,
            notify_failure: true,
            notify_bot_work: false,
            notify_updates: true,
            notify_plan_limits: true,
            notify_sound: false,
            notify_sound_always: false,
            notify_sound_preset: 0,
            dock_badge: true,

            shortcuts: ShortcutsState::default(),

            use_kettu_cloud: true,
            sync_core_domains: [true; 12],
            sync_optional_domains: [false; 4],
            sync_auto_trust_handoff: true,
            sync_executable_gate: false,
            browser_builtin: true,
            browser_engine_mode: 0,
            browser_isolate_projects: true,
            browser_idle_idx: 1,
            browser_open_links_in: 0,
            browser_confirm_links: true,
            confirm_clear_browser: false,

            remote_access: false,
            remote_prevent_sleep: 1,
            remote_direct: true,
            remote_direct_web: false,
            remote_allow_forwards: true,
            remote_allow_lan_forwards: false,
            remote_inbox_confirm: true,
            remote_discoverable: true,
            remote_relay_push: true,
            remote_this_computer_name_mode: 0,
            default_agent_id: Some("codex".into()),
            preview_agents: vec![
                PreviewAgentProfile {
                    id: "claude-code".into(),
                    name: "Claude Code".into(),
                    harness_id: "claude-code",
                    harness_name: "Claude Code",
                    version: "2.1.12",
                    is_default: true,
                    disabled: false,
                    color: None,
                    account_email: None,
                    account_label: Some("Custom model gateway"),
                    account_tier: None,
                    account_kind: "gateway",
                    reports_limits: true,
                    primary_window: None,
                    model_idx: 0,
                    start_mode: None,
                    autocompact_pct: 85,
                },
                PreviewAgentProfile {
                    id: "codex".into(),
                    name: "Codex".into(),
                    harness_id: "codex",
                    harness_name: "Codex",
                    version: "0.42.0",
                    is_default: true,
                    disabled: false,
                    color: None,
                    account_email: Some("alex@example.com"),
                    account_label: Some("ChatGPT Pro"),
                    account_tier: Some("100"),
                    account_kind: "account",
                    reports_limits: true,
                    primary_window: Some(("seven_day", 92.0, 2)),
                    model_idx: 0,
                    start_mode: None,
                    autocompact_pct: 85,
                },
                PreviewAgentProfile {
                    id: "antigravity".into(),
                    name: "Google Antigravity".into(),
                    harness_id: "antigravity",
                    harness_name: "Google Antigravity",
                    version: "1.6.2",
                    is_default: true,
                    disabled: false,
                    color: None,
                    account_email: Some("dev@example.com"),
                    account_label: Some("Google AI Ultra"),
                    account_tier: None,
                    account_kind: "account",
                    reports_limits: true,
                    primary_window: Some(("five_hour", 1.0, 0)),
                    model_idx: 0,
                    start_mode: None,
                    autocompact_pct: 85,
                },
            ],
            auto_session_titles: true,
            prompt_suggestions: true,
            light_model: LightModelPref::Small,
            localize_upstream_titles: true,
            session_title_constraints: String::new(),
            thinking_translation_model: ThinkingModelPref::Follow,
            plan_limit_fallback: false,
            auto_switch_account_on_limit: false,
            auto_archive_finished_sessions: true,
            idle_release: IdleReleaseMode::Auto,
            idle_out_of_view: 5,
            idle_in_view: 30,
            idle_limit: None,
            started_working: None,
            started_reports: None,
            started_unarchived: None,
            custom_roles: Vec::new(),
            harness_enabled: [true, true, true, true, true, true],
            memory_enabled: true,
            bot_memory_enabled: true,
            workflows_enabled: true,
            workflows_suggest: true,
            workflows_max_steps: 3,
            workflows_default_step_agent: 0,
            workflows_auto_agents: [true, true, false],
            bot_concurrency: 2,
            bot_handoff_blocked: true,
            bot_auto_archive: false,
            git_background_fetch: false,
            new_session_workspace: 0,
            autofix_max_failures: 3,
            terminal_shell_idx: 0,
            terminal_font_idx: 0,
            terminal_font_size: 13,
            terminal_ctrl_c_copy: false,
            ssh_enabled: false,
            strict_command_guard: true,
            computer_use_enabled: false,
            computer_use_remote_agent: false,
            computer_use_pause_on_use: true,
            agent_passwords: false,
            artifacts_builtin_mcp: true,
            artifacts_mirror_workspace: false,
            artifacts_auto_publish: false,
            usage_local_scan: true,
            usage_sidebar_mode: 0,
            usage_show_left: false,
            usage_composer_pills: [true, true, false, false, false],
            usage_token_unit: TokenUnit::Compact,
            usage_record_cleared: false,
            confirm_clear_usage: false,
            usage_sync_count: 0,
            scratch_cleared: false,
            proxy_mode: ProxyMode::System,
            browser_proxy_mode: 0,
            record_steps_active: false,
            detailed_diagnostics: false,
            debug_mode: false,
            beta_channel: false,
            auto_download_updates: true,
            update_mirror: false,
            auto_update_extensions: true,
            update_checks_run: 0,
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
enum SettingsEscape {
    Consumed,
    ClearSearch,
    FocusSection,
    FocusHostPicker,
    Dismiss,
}

impl Settings {
    pub(crate) fn is_composing(&self, window: &Window, cx: &gpui::App) -> bool {
        [
            &self.search_input,
            &self.title_rule_input,
            &self.started_working_input,
            &self.started_reports_input,
            &self.started_unarchived_input,
            &self.agent_name_input,
            &self.proxy_url_input,
            &self.proxy_bypass_input,
        ]
        .into_iter()
        .flatten()
        .any(|input| {
            let state = input.read(cx);
            state.focus_handle(cx).is_focused(window) && state.is_composing()
        })
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn search_query(&self) -> &str {
        &self.search_text
    }

    pub(crate) fn consume_escape(&mut self, window: &mut Window, cx: &mut gpui::App) -> bool {
        let focused = self
            .search_input
            .as_ref()
            .is_some_and(|search| search.read(cx).focus_handle(cx).is_focused(window));
        match self.escape_action(focused) {
            SettingsEscape::Consumed => {}
            SettingsEscape::ClearSearch => {
                if let Some(input) = &self.search_input {
                    input.update(cx, |state, cx| state.clean(window, cx));
                }
            }
            SettingsEscape::FocusHostPicker => {
                if let Some(focus) = &self.host_picker_focus {
                    focus.focus(window, cx);
                }
            }
            SettingsEscape::FocusSection => {
                if let Some(focus) = &self.active_nav_focus {
                    focus.focus(window, cx);
                }
            }
            SettingsEscape::Dismiss => return false,
        }
        true
    }

    fn escape_action(&mut self, search_focused: bool) -> SettingsEscape {
        if self.shortcuts.recording.is_some() {
            self.shortcuts.cancel_recording();
            return SettingsEscape::Consumed;
        }
        if self.host_picker_open {
            self.host_picker_open = false;
            self.nav_scroll.scroll_to_item(HOST_PICKER_INDEX);
            return SettingsEscape::FocusHostPicker;
        }
        if self.open_menu.take().is_some() {
            return SettingsEscape::Consumed;
        }
        if self.add_agent_open || self.rename_agent_open || self.confirm_remove_agent {
            self.add_agent_open = false;
            self.add_agent_error = None;
            self.rename_agent_open = false;
            self.confirm_remove_agent = false;
            return SettingsEscape::Consumed;
        }
        if self.confirm_clear_usage || self.confirm_clear_browser {
            self.confirm_clear_usage = false;
            self.confirm_clear_browser = false;
            return SettingsEscape::Consumed;
        }
        if !self.search_text.is_empty() {
            self.search_text.clear();
            self.nav_scroll.scroll_to_item(nav_index(self.section));
            self.scroll_epoch += 1;
            self.flashed_row = None;
            return SettingsEscape::ClearSearch;
        }
        if search_focused {
            self.nav_scroll.scroll_to_item(nav_index(self.section));
            return SettingsEscape::FocusSection;
        }
        if self.subpage.take().is_some() {
            self.scroll_epoch += 1;
            return SettingsEscape::Consumed;
        }
        SettingsEscape::Dismiss
    }

    pub(crate) fn open_section(&mut self, section: SectionId) {
        // Explicit navigation (including history and global search) leaves the results page.
        // The input owns the query and any IME preedit, so start with a fresh field.
        if !self.search_text.is_empty() {
            self.search_text.clear();
            self._search_sub = None;
            self.search_input = None;
        }
        self.section = section;
        self.nav_scroll.scroll_to_item(nav_index(section));
        self.subpage = None;
        self.open_menu = None;
        self.host_picker_open = false;
        self.add_agent_open = false;
        self.add_agent_error = None;
        self.rename_agent_open = false;
        self.confirm_remove_agent = false;
        self.flashed_row = None;
        self.shortcuts.cancel_recording();
        self.scroll_epoch += 1;
    }

    pub(crate) fn sync_typography_to_theme(&self, theme: &mut Theme) {
        let (base_ui, base_prose) = match self.text_scale {
            FontScale::Small => (12.0f32, 13.0f32),
            FontScale::Default => (13.0f32, 14.0f32),
            FontScale::Large => (14.0f32, 15.0f32),
        };
        let factor = f32::from(self.zoom_pct) / 100.0;
        theme.ui = (base_ui * factor * 2.0).round() / 2.0;
        theme.prose = (base_prose * factor * 2.0).round() / 2.0;
    }

    pub(crate) fn follow_mode(&self) -> gpui::FollowMode {
        if self.auto_follow_turns {
            gpui::FollowMode::Tail
        } else {
            gpui::FollowMode::Normal
        }
    }

    pub(crate) fn ui_family(&self) -> &'static str {
        ["Inter", "Manrope"][self.ui_font_idx]
    }

    pub(crate) fn prose_family(&self) -> &'static str {
        ["Inter", "Source Serif 4", "Manrope"][self.prose_font_idx]
    }

    pub(crate) fn code_family(&self) -> &'static str {
        ["JetBrains Mono", "Consolas"][self.code_font_idx]
    }

    pub(crate) fn code_px(&self) -> f32 {
        let base = match self.code_scale {
            FontScale::Small => 11.0f32,
            FontScale::Default => 12.0f32,
            FontScale::Large => 13.5f32,
        };
        let factor = f32::from(self.zoom_pct) / 100.0;
        (base * factor * 2.0).round() / 2.0
    }

    pub(crate) fn row_state(&self) -> RowState<'_> {
        RowState {
            flashed: self.flashed_row,
            focused: None,
            reveal_scroll: self.reveal_scroll.as_ref(),
            narrow: self.narrow_page,
        }
    }

    fn sync_external_theme(&mut self, theme: Theme) {
        match self.last_theme_dark {
            None => self.last_theme_dark = Some(theme.dark),
            Some(prev) if prev != theme.dark => {
                self.color_mode = if theme.dark {
                    ColorMode::Dark
                } else {
                    ColorMode::Light
                };
                self.last_theme_dark = Some(theme.dark);
            }
            _ => {}
        }
        let changed = match self.last_theme_zh {
            None => self.language.is_zh(LanguagePref::system_is_zh()) != theme.zh,
            Some(previous) => previous != theme.zh,
        };
        if changed {
            self.language = if theme.zh {
                LanguagePref::Chinese
            } else {
                LanguagePref::English
            };
        }
        self.last_theme_zh = Some(theme.zh);
    }
}

// The renderer reserves a stable gutter beside the page and the navigation list.
const NAV_LIST_PADDING: f32 = 4.;
const HOST_PICKER_INDEX: usize = CLIENT_SECTIONS.len();

#[derive(Debug)]
struct SettingsLayout {
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    nav_width: f32,
    content_width: f32,
    compact: bool,
}

impl SettingsLayout {
    fn new(width: f32, height: f32, title_bar: f32) -> Self {
        let compact = width < 760.;
        let dialog_width = (width - if compact { 24. } else { 64. }).clamp(0., 1060.);
        let (top, bottom) = if !compact {
            (56., 56.)
        } else if title_bar > 0. {
            (title_bar + 12., 12.)
        } else {
            (24., 24.)
        };
        let nav_width = if compact { 184. } else { 236. };
        Self {
            left: (width - dialog_width) / 2.,
            top,
            width: dialog_width,
            height: (height - top - bottom).max(0.),
            nav_width,
            content_width: (dialog_width - nav_width - SCROLLBAR_WIDTH).max(0.),
            compact,
        }
    }
}

fn nav_index(section: SectionId) -> usize {
    // The host picker is a separate scroll child between the first two groups.
    section.index() + usize::from(section.index() >= HOST_PICKER_INDEX)
}

// Snap cumulative edges so rounding 30px rows and 1px gaps cannot compound down the list.
fn nav_row_metrics(index: usize, scale: f32) -> (f32, f32) {
    let top = index as f32 * 31.;
    let snap = |y: f32| (y * scale).round();
    let gap = if index == 0 {
        0.
    } else {
        (snap(top) - snap(top - 1.)) / scale
    };
    let height = (snap(top + 30.) - snap(top)) / scale;
    (gap, height)
}

struct SidebarSearch<'a> {
    scale: f32,
    focus: &'a [FocusHandle],
    input: &'a Entity<InputState>,
    query: &'a str,
    searching: bool,
    results: &'a SearchResults,
}

impl Workbench {
    pub(crate) fn focus_settings_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.shortcuts.recording.is_some()
            || self.settings.open_menu.is_some()
            || self.settings.host_picker_open
            || self.settings.is_composing(window, cx)
        {
            return;
        }
        let (search_input, _, _, _) = self.ensure_settings_inputs(window, cx);
        search_input.update(cx, |state, cx| {
            state.focus(window, cx);
            if !state.is_composing() {
                state.select_all(window, cx);
            }
        });
        cx.notify();
    }

    pub(crate) fn render_settings(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.settings.sync_external_theme(self.theme);
        if self.live.is_some() {
            self.sync_live_settings(cx);
        }
        let (search_input, title_input, proxy_url, proxy_bypass) =
            self.ensure_settings_inputs(window, cx);

        let t = self.theme;
        let layout = SettingsLayout::new(width, height, crate::layout::BAND);
        let right_w = layout.content_width;
        let narrow_page = right_w <= 600.;
        self.settings.narrow_page = narrow_page;
        let page_scroll =
            window.use_keyed_state(("settings-page", self.settings.scroll_epoch), cx, |_, _| {
                let scroll = ScrollHandle::new();
                self.settings.reveal_scroll = self.settings.flashed_row.map(|_| scroll.clone());
                scroll
            });
        let page_scroll = page_scroll.read(cx).clone();

        let query_str = search_input.read(cx).value().to_string();
        self.settings.search_text.clone_from(&query_str);
        let searching = !query_str.trim().is_empty();
        let results = search_catalog(&query_str, self.live.is_some());

        let current = self.settings.section;
        let focus = window.use_state(cx, |_, cx| {
            // Keep the host selector in the same order as the scroll container's children.
            let nav: Vec<_> = (0..=ALL_SECTIONS.len())
                .map(|_| cx.focus_handle().tab_stop(true))
                .collect();
            (cx.focus_handle(), nav, cx.focus_handle().tab_stop(true))
        });
        let (dialog_focus, nav_focus, close_focus) = focus.read(cx).clone();
        self.settings.active_nav_focus = Some(nav_focus[nav_index(current)].clone());
        self.settings.host_picker_focus = Some(nav_focus[HOST_PICKER_INDEX].clone());
        let active_view = if searching {
            "settings-results"
        } else {
            "settings-active"
        };
        window.use_keyed_state((active_view, current.index()), cx, |window, cx| {
            // The previous page may own focus (e.g. a shortcut recorder).
            // Move it before that control disappears from the dispatch tree.
            if !search_input.read(cx).focus_handle(cx).is_focused(window) {
                nav_focus[nav_index(current)].focus(window, cx);
            }
            self.settings.nav_scroll.scroll_to_item(nav_index(current));
        });

        let left_nav = self.render_settings_sidebar(
            layout.nav_width,
            layout.compact,
            SidebarSearch {
                scale: window.scale_factor(),
                focus: &nav_focus,
                input: &search_input,
                query: &query_str,
                searching,
                results: &results,
            },
            window,
            cx,
        );

        // Offline diagnostics must remain accessible when the host cannot start.
        let page_content = if self.live.is_some()
            && !self.live_settings.loaded()
            && (searching || current != SectionId::About)
        {
            local::connection(self, cx)
        } else if searching {
            self.render_search_results_page(&query_str, &results, &search_input, cx)
        } else {
            self.render_active_section_page(&title_input, &proxy_url, &proxy_bypass, window, cx)
        };

        // Reveal a search match or focused row only once, preserving later user scrolling.
        self.settings.reveal_scroll = None;

        let content_max_w = if searching {
            640.
        } else {
            self.settings.section.max_width()
        };
        let (pt_y, pad_x, pb_y) = if narrow_page {
            (36., 16., 40.)
        } else {
            (40., 32., 48.)
        };
        let wide_harnesses =
            !searching && self.settings.section == SectionId::Harnesses && right_w > 640.;

        let mut body_col = col()
            .w_full()
            .max_w(px(content_max_w))
            .pt(px(pt_y))
            .pb(px(pb_y))
            .px(px(pad_x));
        if wide_harnesses {
            body_col = body_col.ml(px((right_w - 640.) * 0.5));
        } else {
            body_col = body_col.mx_auto();
        }

        let right_pane = col()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                div()
                    .id(("settings-page-scroll", self.settings.scroll_epoch))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pr(px(SCROLLBAR_WIDTH))
                    .track_scroll(&page_scroll)
                    .child(body_col.child(page_content)),
            )
            .child(scrollbar("settings-page-scrollbar", &page_scroll, t))
            .child(
                div()
                    .absolute()
                    .top(px(12.))
                    .right(px(12. + SCROLLBAR_WIDTH))
                    .child(
                        row()
                            .id("btn-settings-close")
                            .role(gpui::Role::Button)
                            .aria_label(t.tr("Close settings", "关闭设置"))
                            .track_focus(&close_focus)
                            .focus_visible(|s| s.bg(t.c("control-on-tint")))
                            .cursor_pointer()
                            .w(px(28.))
                            .h(px(28.))
                            .justify_center()
                            .rounded(px(8.))
                            .hover(|s| s.bg(t.c("shell-hover")))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.settings.shortcuts.cancel_recording();
                                this.settings.open_menu = None;
                                this.settings.host_picker_open = false;
                                this.close_settings(window, cx);
                            }))
                            .child(icon("Cancel01Icon", 16., t.c("shell-muted"))),
                    ),
            );

        row()
            .id("kettu-settings-dialog")
            .track_focus(&dialog_focus)
            .role(gpui::Role::Dialog)
            .aria_label(t.tr("Settings", "设置"))
            .capture_key_down(
                cx.listener(move |this, ev: &gpui::KeyDownEvent, window, cx| {
                    let key = &ev.keystroke;
                    if key.key != "tab"
                        || key.modifiers.control
                        || key.modifiers.alt
                        || key.modifiers.platform
                        || this.settings.shortcuts.recording.is_some()
                        || crate::keys::is_ime_preedit(key)
                        || this.settings.is_composing(window, cx)
                    {
                        return;
                    }
                    if key.modifiers.shift {
                        window.focus_prev(cx);
                        if !dialog_focus.contains_focused(window, cx) {
                            close_focus.focus(window, cx);
                        }
                    } else {
                        window.focus_next(cx);
                        if !dialog_focus.contains_focused(window, cx) {
                            search_input.read(cx).focus_handle(cx).focus(window, cx);
                        }
                    }
                    if let Some(index) = nav_focus.iter().position(|focus| focus.is_focused(window))
                    {
                        this.settings.nav_scroll.scroll_to_item(index);
                    } else if !searching && current == SectionId::Shortcuts {
                        this.settings.flashed_row = None;
                        this.settings.reveal_scroll = Some(page_scroll.clone());
                    }
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .occlude()
            .absolute()
            .top(px(layout.top))
            .left(px(layout.left))
            .w(px(layout.width))
            .h(px(layout.height))
            .items_stretch()
            .font_family(self.settings.ui_family())
            .rounded(px(16.))
            .bg(t.c("bg-app"))
            .shadow(crate::ui::dialog_shadow(t))
            .overflow_hidden()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(left_nav)
            .child(right_pane)
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(16.))
                    .border(px(0.5))
                    .border_color(t.c("shell-line-strong")),
            )
            .into_any_element()
    }

    fn ensure_settings_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (
        Entity<InputState>,
        Entity<InputState>,
        Entity<InputState>,
        Entity<InputState>,
    ) {
        let t = self.theme;
        let search_ph = t.tr("Search settings", "搜索设置");
        let title_ph = t.tr(
            "Always use English, max 6 words, keep technical terms",
            "始终使用简体中文，12 字以内，保留英文技术词",
        );

        if self.settings.search_input.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(search_ph));
            let sub = cx.subscribe_in(&input, window, |this, inp, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    let query = inp.read(cx).value().to_string();
                    if this.settings.search_text != query {
                        this.settings.search_text = query;
                        this.settings.flashed_row = None;
                        this.settings.scroll_epoch += 1;
                        if this.settings.search_text.trim().is_empty() {
                            this.settings
                                .nav_scroll
                                .scroll_to_item(nav_index(this.settings.section));
                        }
                    }
                    cx.notify();
                }
            });
            self.settings.search_input = Some(input);
            self.settings._search_sub = Some(sub);
        }
        if self.settings.title_rule_input.is_none() {
            let initial = self.settings.session_title_constraints.clone();
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(title_ph)
                    .default_value(initial)
            });
            let sub = cx.subscribe_in(&input, window, |this, inp, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    this.commit_title_rule_input(inp, true, window, cx);
                }
            });
            self.settings.title_rule_input = Some(input);
            self.settings._title_rule_sub = Some(sub);
        }
        let unlimited_ph = t.tr("Unlimited", "无限制");
        let make_started_input = |slot: &mut Option<Entity<InputState>>,
                                  sub_slot: &mut Option<Subscription>,
                                  initial: Option<u16>,
                                  idx: usize,
                                  window: &mut Window,
                                  cx: &mut Context<Self>| {
            if slot.is_none() {
                let val = initial.map(|v| v.to_string()).unwrap_or_default();
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(unlimited_ph)
                        .default_value(val)
                });
                let sub = cx.subscribe_in(
                    &input,
                    window,
                    move |this, inp, ev: &InputEvent, window, cx| match ev {
                        InputEvent::Change => {
                            if inp.read(cx).is_composing() {
                                return;
                            }
                            let raw = inp.read(cx).value().to_string();
                            let invalid = parse_started_limit(&raw).is_err();
                            if this.settings.started_invalid[idx] != invalid {
                                this.settings.started_invalid[idx] = invalid;
                                cx.notify();
                            }
                        }
                        InputEvent::Blur | InputEvent::PressEnter { .. } => {
                            this.commit_started_limit_input(idx, inp, true, window, cx);
                        }
                        _ => {}
                    },
                );
                *slot = Some(input);
                *sub_slot = Some(sub);
            }
        };
        let working_val = self.settings.started_working;
        let reports_val = self.settings.started_reports;
        let unarchived_val = self.settings.started_unarchived;
        make_started_input(
            &mut self.settings.started_working_input,
            &mut self.settings._started_working_sub,
            working_val,
            0,
            window,
            cx,
        );
        make_started_input(
            &mut self.settings.started_reports_input,
            &mut self.settings._started_reports_sub,
            reports_val,
            1,
            window,
            cx,
        );
        make_started_input(
            &mut self.settings.started_unarchived_input,
            &mut self.settings._started_unarchived_sub,
            unarchived_val,
            2,
            window,
            cx,
        );
        let name_ph = t.tr("Such as Work or Backup", "如：工作号、备用号");
        if self.settings.agent_name_input.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(name_ph));
            self.settings.agent_name_input = Some(input);
        }
        if self.settings.proxy_url_input.is_none() {
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("http://127.0.0.1:7890")
                    .default_value("http://127.0.0.1:7890")
            });
            self.settings.proxy_url_input = Some(input);
        }
        if self.settings.proxy_bypass_input.is_none() {
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("localhost, 127.0.0.1, *.local")
                    .default_value("localhost, 127.0.0.1, *.local")
            });
            self.settings.proxy_bypass_input = Some(input);
        }

        if self.settings.inputs_locale_zh != Some(t.zh) {
            self.settings.inputs_locale_zh = Some(t.zh);
            if let Some(inp) = &self.settings.search_input {
                inp.update(cx, |state, cx| state.set_placeholder(search_ph, window, cx));
            }
            if let Some(inp) = &self.settings.title_rule_input {
                inp.update(cx, |state, cx| state.set_placeholder(title_ph, window, cx));
            }
            for inp in [
                &self.settings.started_working_input,
                &self.settings.started_reports_input,
                &self.settings.started_unarchived_input,
            ]
            .into_iter()
            .flatten()
            {
                inp.update(cx, |state, cx| {
                    state.set_placeholder(unlimited_ph, window, cx)
                });
            }
            if let Some(inp) = &self.settings.agent_name_input {
                inp.update(cx, |state, cx| state.set_placeholder(name_ph, window, cx));
            }
        }

        (
            self.settings.search_input.as_ref().unwrap().clone(),
            self.settings.title_rule_input.as_ref().unwrap().clone(),
            self.settings.proxy_url_input.as_ref().unwrap().clone(),
            self.settings.proxy_bypass_input.as_ref().unwrap().clone(),
        )
    }

    fn commit_title_rule_input(
        &mut self,
        inp: &Entity<InputState>,
        sync: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> InputCommit {
        let (raw, composing) = {
            let state = inp.read(cx);
            (state.value().to_string(), state.is_composing())
        };
        let (display, outcome) = apply_title_rule_edit(
            &mut self.settings.session_title_constraints,
            &raw,
            composing,
        );
        if let Some(val) = display {
            inp.update(cx, |state, cx| state.set_value(val, window, cx));
        }
        if outcome.changed {
            if sync && self.live.is_some() {
                self.sync_live_settings(cx);
            }
            cx.notify();
        }
        outcome
    }

    fn commit_started_limit_input(
        &mut self,
        idx: usize,
        inp: &Entity<InputState>,
        sync: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> InputCommit {
        let (raw, composing) = {
            let state = inp.read(cx);
            (state.value().to_string(), state.is_composing())
        };
        let slot = match idx {
            0 => &mut self.settings.started_working,
            1 => &mut self.settings.started_reports,
            _ => &mut self.settings.started_unarchived,
        };
        let (display, outcome) = apply_started_limit_edit(
            slot,
            &mut self.settings.started_invalid[idx],
            &raw,
            composing,
        );
        if let Some(val) = display {
            inp.update(cx, |state, cx| state.set_value(val, window, cx));
        }
        if outcome.changed {
            if sync && self.live.is_some() {
                self.sync_live_settings(cx);
            }
            cx.notify();
        } else if outcome.normalized {
            cx.notify();
        }
        outcome
    }

    pub(crate) fn commit_live_settings_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> InputCommit {
        let mut total = InputCommit::default();
        if let Some(inp) = self.settings.title_rule_input.clone() {
            total.merge(self.commit_title_rule_input(&inp, false, window, cx));
        }
        let started = [
            self.settings.started_working_input.clone(),
            self.settings.started_reports_input.clone(),
            self.settings.started_unarchived_input.clone(),
        ];
        for (idx, inp) in started.into_iter().enumerate() {
            if let Some(inp) = inp {
                total.merge(self.commit_started_limit_input(idx, &inp, false, window, cx));
            }
        }
        total
    }

    fn render_settings_sidebar(
        &mut self,
        nav_w: f32,
        narrow_win: bool,
        search: SidebarSearch<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let search_input = search.input;
        let query_str = search.query;
        let search_focus = search_input.read(cx).focus_handle(cx);
        let search_focused = search_focus.is_focused(window);
        let search_for_clear = search_input.clone();
        let find_hint = if cfg!(target_os = "macos") {
            "⌘F"
        } else {
            "Ctrl+F"
        };
        let (nav_pt, nav_pr, nav_pb, nav_pl) = if narrow_win {
            (12., 8., 10., 10.)
        } else {
            (16., 10., 12., 12.)
        };

        let search_box = row()
            .h(px(32.))
            .pl(px(10.))
            .pr(px(8.))
            .gap(px(8.))
            .rounded(px(9.))
            .bg(t.c("shell-card"))
            .shadow(controls::card_shadows(t, search_focused))
            .cursor_text()
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.settings.host_picker_open = false;
                    this.settings.open_menu = None;
                    if !search_focus.is_focused(window) {
                        search_focus.focus(window, cx);
                    }
                    window.prevent_default();
                    cx.notify();
                }),
            )
            .child(icon("Search01Icon", 14., t.c("shell-muted")))
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(search_input)
                        .appearance(false)
                        .bordered(false)
                        .focus_bordered(false)
                        .px_0()
                        .py_0()
                        .w_full()
                        .text_size(px(t.ui))
                        .text_color(t.c("shell-ink")),
                ),
            )
            .when(query_str.is_empty(), |el| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(t.ui - 2.))
                        .text_color(t.c("shell-faint"))
                        .child(find_hint),
                )
            })
            .when(!query_str.is_empty(), |el| {
                el.child(
                    row()
                        .id("btn-clear-settings-search")
                        .role(gpui::Role::Button)
                        .aria_label(t.tr("Clear search", "清除搜索"))
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(|s| s.border_1().border_color(t.c("focus-ring-color")))
                        .cursor_pointer()
                        .w(px(18.))
                        .h(px(18.))
                        .justify_center()
                        .rounded(px(99.))
                        .bg(t.c("shell-chip"))
                        .hover(|s| s.bg(t.c("shell-chip-hover")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.settings.flashed_row = None;
                            search_for_clear.update(cx, |state, cx| {
                                state.clean(window, cx);
                                state.focus(window, cx);
                            });
                            cx.notify();
                        }))
                        .child(icon("Cancel01Icon", 11., t.c("shell-muted"))),
                )
            });

        let picker_open = self.settings.host_picker_open;
        let picker_focus = search.focus[HOST_PICKER_INDEX].clone();
        let host_mark = host_os_mark();
        let host_name = self.sidebar.host_name.clone();

        let host_picker = col()
            .flex_shrink_0()
            .mt(px(6.))
            .border_t(px(0.5))
            .border_color(t.c("border-subtle"))
            .pt(px(19.5))
            .pb(px(6.))
            .gap(px(6.))
            .child(
                div()
                    .px(px(6.))
                    .text_size(px(t.ui - 1.))
                    .line_height(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("shell-faint"))
                    .child(t.tr("Settings for", "设置对象")),
            )
            .child(
                controls::select_button(
                    t,
                    "btn-settings-host-picker",
                    t.tr("Settings for this computer", "设置对象，本机"),
                    picker_open,
                )
                .track_focus(&picker_focus)
                .min_w(px(160.))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.settings.open_menu = None;
                    this.settings.host_picker_open = !this.settings.host_picker_open;
                    this.settings.nav_scroll.scroll_to_item(HOST_PICKER_INDEX);
                    cx.notify();
                }))
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .gap(px(8.))
                        .child(row().size(px(16.)).justify_center().child(icon(
                            host_mark,
                            14.,
                            t.c("shell-faint"),
                        )))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(t.ui))
                                .font_weight(FontWeight::NORMAL)
                                .text_color(t.c("shell-ink"))
                                .child(t.tr("This computer", "本机")),
                        ),
                )
                .child(icon("ArrowDown01Icon", 14., t.c("shell-faint"))),
            )
            .when(picker_open, |el| {
                el.child(
                    col()
                        .p(px(4.))
                        .gap(px(2.))
                        .rounded(px(8.))
                        .bg(t.c("bg-app"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .child(
                            row()
                                .id("host-opt-local")
                                .role(gpui::Role::Button)
                                .aria_label(t.tr("This computer", "本机"))
                                .aria_selected(true)
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(|s| {
                                    s.border_1().border_color(t.c("focus-ring-color"))
                                })
                                .cursor_pointer()
                                .h(px(30.))
                                .px(px(8.))
                                .justify_between()
                                .rounded(px(6.))
                                .bg(t.c("shell-select"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.settings.host_picker_open = false;
                                    picker_focus.focus(window, cx);
                                    cx.notify();
                                }))
                                .child(
                                    row()
                                        .min_w_0()
                                        .gap(px(6.))
                                        .child(icon(host_mark, 13., t.c("shell-ink")))
                                        .child(
                                            div()
                                                .text_size(px(t.ui - 0.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("shell-ink"))
                                                .truncate()
                                                .child(format!(
                                                    "{} ({host_name})",
                                                    t.tr("This computer", "本机")
                                                )),
                                        ),
                                )
                                .child(icon("Tick02Icon", 13., t.c("control-on"))),
                        )
                        .child(
                            row()
                                .id("host-opt-add-remote")
                                .role(gpui::Role::Button)
                                .aria_label(t.tr("Add computer…", "添加电脑…"))
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(|s| s.bg(t.c("control-on-tint")))
                                .cursor_pointer()
                                .h(px(28.))
                                .px(px(8.))
                                .gap(px(6.))
                                .rounded(px(6.))
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.settings.open_section(SectionId::Remote);
                                    cx.notify();
                                }))
                                .child(icon("Add01Icon", 13., t.c("shell-muted")))
                                .child(
                                    div()
                                        .text_size(px(t.ui - 0.5))
                                        .text_color(t.c("shell-muted"))
                                        .child(t.tr("Add computer…", "添加电脑…")),
                                ),
                        ),
                )
            });

        let mut nav_list = col()
            .id("settings-nav-scroll")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.settings.nav_scroll)
            .pl(px(NAV_LIST_PADDING))
            .pr(px(NAV_LIST_PADDING + SCROLLBAR_WIDTH));
        let item = |&section: &SectionId| self.render_nav_item(section, &search, cx);
        nav_list = nav_list.children(CLIENT_SECTIONS.iter().map(item));
        nav_list = nav_list.child(host_picker);
        let item = |&section: &SectionId| self.render_nav_item(section, &search, cx);
        nav_list = nav_list.children(HOST_SECTIONS.iter().chain(APP_SECTIONS).map(item));

        col()
            .w(px(nav_w))
            .flex_shrink_0()
            .h_full()
            .pt(px(nav_pt))
            .pb(px(nav_pb))
            .rounded_tl(px(15.5))
            .rounded_bl(px(15.5))
            .bg(t.c("shell-frame"))
            .relative()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .border_r(px(0.5))
                    .border_color(t.c("border-subtle")),
            )
            .child(
                div()
                    .pl(px(nav_pl + 6.))
                    .pr(px(nav_pr + 6.))
                    .pt(px(2.))
                    .pb(px(12.))
                    .text_size(px(14.))
                    .line_height(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("shell-ink"))
                    .child(t.tr("Settings", "设置")),
            )
            .child(
                div()
                    .pl(px(nav_pl))
                    .pr(px(nav_pr))
                    .mb(px(8.))
                    .child(search_box),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .ml(px(nav_pl - NAV_LIST_PADDING))
                    .mr(px(nav_pr - NAV_LIST_PADDING))
                    .child(nav_list)
                    .child(scrollbar(
                        "settings-nav-scrollbar",
                        &self.settings.nav_scroll,
                        t,
                    )),
            )
    }

    fn render_nav_item(
        &self,
        sec: SectionId,
        search: &SidebarSearch<'_>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        if self.live.is_some() && !sec.available_in_live() {
            // ScrollHandle and the tab order share stable child indices.
            // Reserve the index without creating a visible or focusable row.
            return div().id(("settings-hidden", sec.index())).h(px(0.));
        }
        let t = self.theme;
        let searching = search.searching;
        let hit_count = search.results.per_section[sec.index()];
        let active = !searching && self.settings.section == sec;
        let dimmed = searching && hit_count == 0;
        let (gap, height) = nav_row_metrics(sec.index(), search.scale);

        row()
            .id(("settings-nav-sec", sec.index()))
            .role(gpui::Role::Button)
            .aria_label(sec.title(t))
            .aria_selected(active)
            .track_focus(&search.focus[nav_index(sec)])
            .focus_visible(|s| {
                s.shadow(vec![
                    BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color"))
                        .spread_radius(px(1.5))
                        .inset(),
                ])
            })
            .flex_shrink_0()
            .mt(px(gap))
            .when(sec == APP_SECTIONS[0], |s| {
                s.mt(px(12.)).relative().child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(px(-6.))
                        .h(px(0.5))
                        .bg(t.c("border-subtle")),
                )
            })
            .cursor_pointer()
            .h(px(height))
            .px(px(6.))
            .gap(px(8.))
            .justify_between()
            .rounded(px(8.))
            .when(active, |s| s.bg(t.c("shell-select")))
            .when(!active, |s| s.hover(|h| h.bg(t.c("shell-hover"))))
            .when(dimmed, |s| s.opacity(0.42))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.settings.open_section(sec);
                cx.notify();
            }))
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .gap(px(8.))
                    .child(icon(
                        sec.icon(),
                        15.,
                        if active {
                            t.c("shell-ink")
                        } else {
                            t.c("shell-row")
                        },
                    ))
                    .child(
                        div()
                            .text_size(px(t.ui))
                            .line_height(px(20.))
                            .font_weight(if active {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if active {
                                t.c("shell-ink")
                            } else {
                                t.c("shell-row")
                            })
                            .truncate()
                            .child(sec.title(t)),
                    ),
            )
            .when(searching && hit_count > 0, |el| {
                el.child(
                    row()
                        .min_w(px(18.))
                        .h(px(18.))
                        .px(px(5.))
                        .mr(px(2.))
                        .justify_center()
                        .rounded(px(99.))
                        .bg(t.c("shell-accent-soft"))
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("shell-accent"))
                        .child(hit_count.to_string()),
                )
            })
    }

    fn render_search_results_page(
        &mut self,
        query_str: &str,
        results: &SearchResults,
        search_input: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let trimmed = query_str.trim();
        let subtitle = if t.zh {
            format!(
                "“{trimmed}”匹配 {} 项设置。按 Esc 清除搜索。",
                results.total
            )
        } else {
            format!(
                "{} settings match “{}”. Esc clears the search.",
                results.total, trimmed
            )
        };

        let clear_for_btn = search_input.clone();
        let mut root = col().child(
            row()
                .justify_between()
                .items_start()
                .gap(px(12.))
                .child(page_header(
                    t,
                    t.tr("Search results", "搜索结果"),
                    &subtitle,
                ))
                .child(ghost_btn(
                    t,
                    "btn-exit-search",
                    t.tr("Clear search", "清除搜索"),
                    cx,
                    move |this, window, cx| {
                        this.settings.flashed_row = None;
                        clear_for_btn.update(cx, |state, cx| state.clean(window, cx));
                        cx.notify();
                    },
                )),
        );

        if results.total == 0 {
            let no_match = if t.zh {
                format!("没有与“{trimmed}”相符的设置")
            } else {
                format!("No settings match “{trimmed}”")
            };
            return root.child(empty_state_card(
                t,
                "Search01Icon",
                &no_match,
                t.tr(
                    "Try another word, such as theme, proxy or shell.",
                    "试试其他关键词，例如“主题”“代理”或 Shell。",
                ),
                None,
            ));
        }

        for sec in ALL_SECTIONS.iter().copied() {
            if results.per_section[sec.index()] == 0 {
                continue;
            }
            let sec_hits: Vec<_> = results
                .hits
                .iter()
                .copied()
                .filter(|e| e.section == sec)
                .collect();

            let mut sec_card = card(t, false);
            for (pos, entry) in sec_hits.into_iter().enumerate() {
                let target_sec = entry.section;
                let target_row = entry.row_id;

                sec_card = sec_card.child(
                    row()
                        .id(("search-hit", (target_sec.index() * 100) + pos))
                        .role(gpui::Role::Button)
                        .aria_label(t.tr(entry.en_title, entry.zh_title))
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(|s| s.bg(t.c("control-on-tint")))
                        .cursor_pointer()
                        .min_h(px(58.))
                        .py(px(10.))
                        .pl(px(16.))
                        .pr(px(12.))
                        .gap(px(12.))
                        .justify_between()
                        .when(pos > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .hover(|s| s.bg(t.c("shell-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.settings.open_section(target_sec);
                            this.settings.flashed_row = Some(target_row);
                            this.settings.flash_timer = Some(cx.spawn(async move |view, cx| {
                                cx.background_executor()
                                    .timer(std::time::Duration::from_millis(1200))
                                    .await;
                                if let Some(view) = view.upgrade() {
                                    view.update(cx, |this, cx| {
                                        this.settings.flashed_row = None;
                                        cx.notify();
                                    });
                                }
                            }));
                            cx.notify();
                        }))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(
                                    row()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .px(px(5.))
                                                .py(px(1.))
                                                .rounded(px(4.))
                                                .bg(t.c("tone-amber-halo"))
                                                .text_size(px(t.ui - 2.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("shell-ink"))
                                                .child(t.tr(entry.en_group, entry.zh_group)),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(t.ui))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("shell-strong"))
                                                .child(t.tr(entry.en_title, entry.zh_title)),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(t.ui - 1.))
                                        .line_height(px(17.))
                                        .text_color(t.c("shell-muted"))
                                        .child(t.tr(entry.en_desc, entry.zh_desc)),
                                ),
                        )
                        .child(icon("ArrowRight01Icon", 15., t.c("shell-faint"))),
                );
            }

            root = root
                .child(
                    row()
                        .mt(px(22.))
                        .gap(px(7.))
                        .child(icon(sec.icon(), 15., t.c("shell-muted")))
                        .child(
                            div()
                                .text_size(px(t.ui + 0.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("shell-strong"))
                                .child(sec.title(t)),
                        ),
                )
                .child(sec_card);
        }

        root
    }

    fn render_active_section_page(
        &mut self,
        title_input: &Entity<InputState>,
        proxy_url: &Entity<InputState>,
        proxy_bypass: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        if self.live.is_some()
            && let Some(page) = local::section(self, title_input, window, cx)
        {
            return page;
        }
        match self.settings.section {
            SectionId::General => client_pages::render_general_page(self, cx),
            SectionId::Appearance => client_pages::render_appearance_page(self, cx),
            SectionId::Conversation => client_pages::render_conversation_page(self, cx),
            SectionId::Notifications => client_pages::render_notifications_page(self, cx),
            SectionId::Shortcuts => render_shortcuts_page(self, window, cx),
            SectionId::Account => client_pages::render_account_page(self, cx),
            SectionId::Browser => client_pages::render_browser_page(self, cx),
            SectionId::Remote => host_pages::render_remote_page(self, cx),
            SectionId::Agents => {
                agents_page::render_preview_agents_page(self, title_input, window, cx)
            }
            SectionId::Roles => host_pages::render_roles_page(self, cx),
            SectionId::Harnesses => host_pages::render_harnesses_page(self, cx),
            SectionId::Providers => host_pages::render_providers_page(self, cx),
            SectionId::Memory => host_pages::render_memory_page(self, cx),
            SectionId::Workflows => host_pages::render_workflows_page(self, cx),
            SectionId::Bots => host_pages::render_bots_page(self, cx),
            SectionId::Devtools => host_pages::render_devtools_page(self, cx),
            SectionId::Permissions => host_pages::render_permissions_page(self, cx),
            SectionId::Artifacts => host_pages::render_artifacts_page(self, cx),
            SectionId::Usage => host_pages::render_usage_page(self, cx),
            SectionId::Storage => host_pages::render_storage_page(self, cx),
            SectionId::Advanced => {
                host_pages::render_advanced_page(self, proxy_url, proxy_bypass, cx)
            }
            SectionId::Updates => host_pages::render_updates_page(self, cx),
            SectionId::About => host_pages::render_about_page(self, cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_dialog_reserves_native_title_and_scrollbar_space() {
        let compact = SettingsLayout::new(640., 600., 40.);
        assert!(compact.compact);
        assert_eq!((compact.left, compact.width), (12., 616.));
        assert_eq!((compact.top, compact.height), (52., 536.));
        assert_eq!((compact.nav_width, compact.content_width), (184., 422.));

        let mac = SettingsLayout::new(640., 600., 0.);
        assert_eq!((mac.top, mac.height), (24., 552.));

        let wide = SettingsLayout::new(1280., 820., 40.);
        assert!(!wide.compact);
        assert_eq!((wide.left, wide.width), (110., 1060.));
        assert_eq!((wide.top, wide.height), (56., 708.));
        assert_eq!((wide.nav_width, wide.content_width), (236., 814.));
    }

    #[test]
    fn live_search_keeps_all_sections_and_excludes_unsupported_shortcuts() {
        assert!(!live_shortcut("toggleWindow"));
        assert!(live_shortcut("toggleSwarm"));
        assert!(!search_catalog("global hotkey", false).hits.is_empty());
        assert!(
            search_catalog("global hotkey", true)
                .hits
                .iter()
                .all(|hit| hit.row_id != "shortcut-global-toggle")
        );
        assert!(
            search_catalog("toggleSwarm", true)
                .hits
                .iter()
                .any(|hit| hit.row_id == "toggleSwarm")
        );
        for query in [
            "Remote",
            "Updates",
            "代理",
            "usage",
            "工作流",
            "工作树",
            "SSH",
        ] {
            assert!(
                !search_catalog(query, true).hits.is_empty(),
                "expected live search hit for {query}"
            );
        }
        assert!(
            search_catalog("许可证", true)
                .hits
                .iter()
                .any(|row| row.section == SectionId::About)
        );
    }

    #[test]
    fn navigation_keeps_the_same_total_spacing_across_scale_factors() {
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            let mut accumulated = 0.;
            for index in 0..ALL_SECTIONS.len() {
                let (gap, height) = nav_row_metrics(index, scale);
                accumulated += (gap * scale).round() + (height * scale).round();
                assert_eq!(accumulated, ((index as f32 * 31. + 30.) * scale).round());
            }
        }
    }

    #[test]
    fn reveal_scrolls_to_the_section_after_the_host_picker() {
        let items: Vec<_> = CLIENT_SECTIONS
            .iter()
            .copied()
            .map(Some)
            .chain([None])
            .chain(HOST_SECTIONS.iter().chain(APP_SECTIONS).copied().map(Some))
            .collect();
        for &section in ALL_SECTIONS {
            assert_eq!(items[nav_index(section)], Some(section));
        }
    }

    #[test]
    fn explicit_navigation_leaves_search_even_for_the_same_section() {
        for section in [SectionId::Remote, SectionId::Shortcuts] {
            let mut settings = Settings {
                section: SectionId::Remote,
                search_text: "语言".into(),
                host_picker_open: true,
                ..Settings::default()
            };
            settings.open_section(section);
            assert_eq!(settings.section, section);
            assert!(settings.search_text.is_empty());
            assert_eq!(settings.escape_action(false), SettingsEscape::Dismiss);
        }
    }

    #[test]
    fn escape_returns_to_the_host_button_without_leaving_the_section() {
        let mut settings = Settings {
            section: SectionId::Remote,
            host_picker_open: true,
            ..Settings::default()
        };
        assert_eq!(
            settings.escape_action(false),
            SettingsEscape::FocusHostPicker
        );
        assert!(!settings.host_picker_open);
        assert_eq!(settings.section, SectionId::Remote);
        assert_eq!(nav_index(SectionId::Remote), HOST_PICKER_INDEX + 1);
        assert_eq!(settings.escape_action(false), SettingsEscape::Dismiss);
    }

    #[test]
    fn escape_closes_the_menu_then_clears_search_then_leaves_the_field() {
        for query in ["语言", "language", "   "] {
            let mut settings = Settings {
                search_text: query.to_owned(),
                open_menu: Some("menu-general-lang"),
                ..Settings::default()
            };
            assert_eq!(settings.escape_action(true), SettingsEscape::Consumed);
            assert_eq!(settings.open_menu, None);
            assert_eq!(settings.search_text, query);
            assert_eq!(settings.escape_action(true), SettingsEscape::ClearSearch);
            assert!(settings.search_text.is_empty());
            assert_eq!(settings.escape_action(true), SettingsEscape::FocusSection);
            assert_eq!(settings.escape_action(false), SettingsEscape::Dismiss);
        }
    }

    #[test]
    fn explicit_language_stays_distinct_from_matching_system() {
        for (system_zh, explicit, title, system_title) in [
            (
                true,
                LanguagePref::Chinese,
                "简体中文",
                "跟随系统（简体中文）",
            ),
            (false, LanguagePref::English, "English", "System (English)"),
        ] {
            assert_eq!(LanguagePref::System.is_zh(system_zh), system_zh);
            assert_eq!(LanguagePref::System.label(system_title), system_title);
            assert_eq!(explicit.is_zh(system_zh), system_zh);
            assert_eq!(explicit.is_zh(!system_zh), system_zh);
            assert_eq!(explicit.label(system_title), title);
        }
    }

    #[test]
    fn title_rule_and_started_limit_commits_preserve_ime_and_invalid_drafts() {
        let mut rule = "Keep short".to_owned();
        let (display, outcome) = apply_title_rule_edit(&mut rule, "Keep short zhong", true);
        assert_eq!(display, None);
        assert_eq!(rule, "Keep short");
        assert!(!outcome.changed && outcome.uncommitted);

        let (display, outcome) = apply_title_rule_edit(&mut rule, "  Use\tEnglish\nnow  ", false);
        assert_eq!(display.as_deref(), Some("Use English now"));
        assert_eq!(rule, "Use English now");
        assert!(outcome.changed && outcome.normalized && !outcome.uncommitted);

        // Equivalent whitespace normalizes display without triggering a redundant settings sync.
        let (display, outcome) = apply_title_rule_edit(&mut rule, "  Use   English now ", false);
        assert_eq!(display.as_deref(), Some("Use English now"));
        assert!(!outcome.changed && outcome.normalized && !outcome.uncommitted);

        let mut limit = Some(4u16);
        let mut invalid = false;
        let (display, outcome) = apply_started_limit_edit(&mut limit, &mut invalid, "12", true);
        assert_eq!(display, None);
        assert_eq!(limit, Some(4));
        assert!(!invalid);
        assert!(!outcome.changed && outcome.uncommitted);

        let (display, outcome) = apply_started_limit_edit(&mut limit, &mut invalid, "0", false);
        assert_eq!(display, None);
        assert_eq!(limit, Some(4));
        assert!(invalid);
        assert!(!outcome.changed && outcome.normalized && outcome.uncommitted);

        let (display, outcome) = apply_started_limit_edit(&mut limit, &mut invalid, " 8 ", false);
        assert_eq!(display.as_deref(), Some("8"));
        assert_eq!(limit, Some(8));
        assert!(!invalid);
        assert!(outcome.changed && outcome.normalized && !outcome.uncommitted);

        let (display, outcome) = apply_started_limit_edit(&mut limit, &mut invalid, "   ", false);
        assert_eq!(display.as_deref(), Some(""));
        assert_eq!(limit, None);
        assert!(!invalid);
        assert!(outcome.changed && !outcome.uncommitted);
    }
}
