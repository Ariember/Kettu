mod access;
mod agents_page;
mod appearance;
mod bots;
mod catalog;
mod client_pages;
mod confirm;
pub(crate) mod controls;
pub(crate) mod harnesses;
mod host_pages;
mod host_picker;
mod host_scope;
mod local;
mod memory;
mod messages;
mod providers;
mod results;
mod roles;
mod select;
mod shortcuts_page;
pub(crate) mod sounds;
pub(crate) mod update_preferences;
pub(crate) mod usage;
pub(crate) mod workflows;

use gpui::{
    AnyElement, BoxShadow, Context, Div, Entity, FocusHandle, Focusable, FontWeight, ScrollHandle,
    Subscription, Window, div, prelude::*, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use std::{cell::Cell, rc::Rc, time::Instant};

use crate::{
    Workbench,
    ui::{SCROLLBAR_WIDTH, Theme, col, icon, row, scrollbar},
};

pub(crate) use appearance::themes;
pub(crate) use appearance::{
    AppIcon, EffortOptions, SidebarPage, Toolbar, ToolbarItem, TrayStyle, effort_control,
    effort_glow, setting_row_label,
};
pub(crate) use bots::BotPolicy;
use catalog::{
    ALL_SECTIONS, APP_SECTIONS, CLIENT_SECTIONS, HOST_SECTIONS, SearchResults, search_catalog,
};
pub(crate) use catalog::{SectionId, SubPage};
use controls::RowState;
pub(crate) use host_picker::ComputerName;
pub(crate) use shortcuts_page::{SHORTCUT_DEFS, combo_to_caps};
use shortcuts_page::{ShortcutsState, render_shortcuts_page};

pub(crate) fn live_shortcut(action: &str) -> bool {
    matches!(action, "toggleWindow" | "captureArea")
        || SHORTCUT_DEFS.iter().any(|def| def.row_id == action)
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

pub(crate) const UI_SIZE_MIN: u8 = 12;
pub(crate) const UI_SIZE_MAX: u8 = 16;
pub(crate) const DEFAULT_UI_SIZE: u8 = 13;

pub(crate) const TEXT_SIZE_MIN: u8 = 12;
pub(crate) const TEXT_SIZE_MAX: u8 = 22;
pub(crate) const DEFAULT_TEXT_SIZE: u8 = 15;

pub(crate) const CODE_SIZE_MIN: u8 = 10;
pub(crate) const CODE_SIZE_MAX: u8 = 20;
pub(crate) const DEFAULT_CODE_SIZE: u8 = 12;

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

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum CloseBehavior {
    Quit,
    Hide,
    Minimize,
}

impl CloseBehavior {
    /// Mirrors `closeBehavior()` in `src/shared/close-behavior.ts`.
    pub(crate) fn effective(
        keep_in_tray: bool,
        minimize_on_close: bool,
        tray_available: bool,
        remote_locks_tray: bool,
    ) -> Self {
        if !keep_in_tray && !remote_locks_tray {
            Self::Quit
        } else if minimize_on_close || !tray_available {
            Self::Minimize
        } else {
            Self::Hide
        }
    }

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Quit => t.setting("general.closeWindow.quit"),
            Self::Hide => {
                if cfg!(target_os = "windows") {
                    t.setting("general.closeWindow.hide")
                } else {
                    t.setting("general.closeWindow.hideLinux")
                }
            }
            Self::Minimize => t.setting("general.closeWindow.minimize"),
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct PluginNoticeChoice {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) sound: Option<sounds::Preset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) when: Option<String>,
}

fn default_remote_desktop_quality() -> String {
    "auto".to_owned()
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteDesktopPrefs {
    #[serde(default = "default_remote_desktop_quality")]
    pub(crate) default_quality: String,
    #[serde(default)]
    pub(crate) auto_lock_on_disconnect: bool,
    #[serde(default = "default_true")]
    pub(crate) smart_modifier_map: bool,
    #[serde(default = "default_true")]
    pub(crate) share_clipboard: bool,
}

impl Default for RemoteDesktopPrefs {
    fn default() -> Self {
        Self {
            default_quality: default_remote_desktop_quality(),
            auto_lock_on_disconnect: false,
            smart_modifier_map: true,
            share_clipboard: true,
        }
    }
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
    select_anchor: select::AnchorState,
    pub(crate) host_picker_open: bool,
    pub(crate) host_scope: Option<host_scope::Scope>,
    flashed_row: Option<&'static str>,
    flashed_item: Option<String>,
    reveal_scroll: std::cell::RefCell<Option<ScrollHandle>>,
    control_bounds: Option<Rc<controls::ControlBounds>>,
    flash_timer: Option<gpui::Task<()>>,
    pub(crate) narrow_page: bool,
    pub(crate) body_width: f32,
    row_scale: f32,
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
    pub(crate) agent_dialog: Option<agents_page::AddDialog>,
    pub(crate) agent_key: Option<agents_page::KeyDialog>,
    pub(crate) agent_proxy: Option<agents_page::AgentProxyEditor>,
    pub(crate) add_agent_color: &'static str,
    pub(crate) add_agent_error: Option<String>,
    pub(crate) rename_agent_open: bool,
    pub(crate) confirm_remove_agent: bool,
    pub(crate) publishing_token: Option<crate::settings_live::publishing::TokenField>,
    pub(crate) proxy_editors: [crate::settings_live::system::network::Editor; 2],
    inputs_locale_zh: Option<bool>,

    pub(crate) language: LanguagePref,
    pub(crate) color_mode: ColorMode,
    pub(crate) color_theme: String,
    pub(crate) theme_mix: serde_json::Value,
    pub(crate) last_theme_dark: Option<bool>,
    pub(crate) last_theme_zh: Option<bool>,
    pub(crate) always_reduce_motion: bool,
    pub(crate) background_motion: bool,
    pub(crate) trust_in_kettu_look: bool,
    pub(crate) launch_at_login: bool,
    pub(crate) restore_last_session: bool,
    pub(crate) auto_resume_after_update: bool,
    pub(crate) keep_in_tray: bool,
    pub(crate) minimize_on_close: bool,
    pub(crate) confirm_quit: bool,
    pub(crate) scratch_session_subdirs: bool,

    pub(crate) effort_style: EffortStyle,
    pub(crate) effort_preview: EffortLevel,
    pub(crate) effort_ambient_glow: bool,
    pub(crate) effort_translated: bool,
    pub(crate) app_icon_style: AppIcon,
    pub(crate) mac_sync_app_bundle_icon: bool,
    pub(crate) tray_icon_visible: bool,
    pub(crate) tray_icon_style: Option<TrayStyle>,
    pub(crate) tray_icon_color: String,
    pub(crate) always_on_top: bool,
    pub(crate) zoom_pct: u16,
    pub(crate) ui_size: u8,
    pub(crate) text_size: u8,
    pub(crate) code_size: u8,
    pub(crate) code_ligatures: bool,
    pub(crate) fonts: std::collections::BTreeMap<String, String>,
    pub(crate) plugin_positions: crate::settings_live::Positions,
    pub(crate) tray_widgets: Vec<serde_json::Value>,
    pub(crate) project_sort: crate::sidebar::ProjectSortMode,
    pub(crate) toolbar: Toolbar,
    pub(crate) sidebar_order: [SidebarPage; 6],
    appearance: appearance::State,
    pub(crate) activity_sidebar: bool,
    pub(crate) hover_open_sidebar: bool,
    pub(crate) sidebar_auto_follow: bool,
    pub(crate) sidebar_activity_time: bool,
    pub(crate) collapse_empty_panel: bool,
    pub(crate) flat_sidebar: bool,
    pub(crate) sidebar_pages: [bool; 7],

    pub(crate) send_with_enter: bool,
    pub(crate) queue_while_running: bool,
    pub(crate) restore_cancelled_prompt: bool,
    pub(crate) restore_cancelled_attachments: bool,
    pub(crate) new_session_list: usize,
    pub(crate) guided_questions: bool,
    pub(crate) thinking_mode: usize,
    pub(crate) auto_translate_thoughts: bool,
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

    pub(crate) test_notification: Option<sounds::TestNotification>,
    pub(crate) sound_preview: Option<sounds::Preview>,
    pub(crate) notify_turn_done: bool,
    pub(crate) notify_permission: bool,
    pub(crate) notify_routines: bool,
    pub(crate) notify_failure: bool,
    pub(crate) notify_sub_sessions: bool,
    pub(crate) notify_bot_work: bool,
    pub(crate) notify_updates: bool,
    pub(crate) notify_plan_limits: bool,
    pub(crate) notify_plugins: bool,
    pub(crate) notify_plugin_kinds: std::collections::BTreeMap<String, PluginNoticeChoice>,
    pub(crate) notify_sound: bool,
    pub(crate) notify_sound_always: bool,
    pub(crate) notify_sounds: sounds::Sounds,
    pub(crate) dock_badge: bool,
    pub(crate) notification_island: bool,

    pub(crate) shortcuts: ShortcutsState,

    pub(crate) use_kettu_cloud: bool,
    pub(crate) marketplace_catalog: bool,
    pub(crate) browser: crate::links::BrowserPrefs,
    pub(crate) browser_open_links_in: crate::links::OpenLinksIn,
    pub(crate) browser_sites: crate::links::RememberedSites,
    pub(crate) browser_confirm_links: bool,

    pub(crate) remote_access: bool,
    pub(crate) remote_desktop: RemoteDesktopPrefs,
    pub(crate) this_computer_name: ComputerName,
    pub(crate) custom_host_name: Option<String>,
    pub(crate) default_agent_id: Option<String>,
    pub(crate) use_last_agent: bool,
    pub(crate) last_used_agent: Option<String>,
    pub(crate) preview_agents: Vec<PreviewAgentProfile>,
    pub(crate) auto_session_titles: bool,
    pub(crate) prompt_suggestions: bool,
    pub(crate) reply_cards: String,
    pub(crate) light_model: LightModelPref,
    pub(crate) localize_upstream_titles: bool,
    pub(crate) session_title_constraints: String,
    pub(crate) thinking_translation_model: ThinkingModelPref,
    pub(crate) plan_limit_fallback: bool,
    pub(crate) pi_permission_modes: bool,
    pub(crate) auto_switch_account_on_limit: bool,
    pub(crate) auto_archive_finished_sessions: bool,
    pub(crate) idle_release: IdleReleaseMode,
    pub(crate) idle_out_of_view: u16,
    pub(crate) idle_in_view: u16,
    pub(crate) idle_limit: Option<u8>,
    pub(crate) idle_compact: bool,
    pub(crate) started_working: Option<u16>,
    pub(crate) started_reports: Option<u16>,
    pub(crate) started_unarchived: Option<u16>,
    pub(crate) harness: harnesses::State,
    pub(crate) workflow: workflows::Policy,
    workflow_editor: workflows::Editor,
    pub(crate) bot_policy: BotPolicy,
    bot_limit: bots::LimitInput,
    pub(crate) bot_auto_archive: bool,
    pub(crate) git_background_fetch: bool,
    pub(crate) new_session_workspace: usize,
    pub(crate) autofix_max_failures: u8,
    autofix_input: Option<Entity<InputState>>,
    _autofix_subscription: Option<Subscription>,
    autofix_invalid: bool,
    pub(crate) terminal_font_family: Option<String>,
    pub(crate) terminal_font_size: u8,
    pub(crate) terminal_ctrl_c_copy: bool,
    pub(crate) ssh_enabled: bool,
    pub(crate) strict_command_guard: bool,
    pub(crate) computer_use_enabled: bool,
    pub(crate) computer_use_remote_agent: bool,
    pub(crate) computer_use_pause_on_use: bool,
    pub(crate) computer_stop_shortcut: String,
    pub(crate) computer_stop_recording: bool,
    pub(crate) agent_passwords: bool,
    pub(crate) artifacts_builtin_mcp: bool,
    pub(crate) artifacts_mirror_workspace: bool,
    pub(crate) usage_local_scan: bool,
    pub(crate) usage_sidebar_mode: usize,
    pub(crate) usage_show_left: bool,
    pub(crate) usage_composer_pills: [bool; 5],
    pub(crate) usage_token_unit: TokenUnit,
    preview_cleared_logs: std::collections::HashSet<String>,
    confirmation: Option<confirm::Confirmation>,
    pub(crate) release: update_preferences::Release,
    pub(crate) auto_update_extensions: bool,
    pub(crate) check_agents: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            section: SectionId::General,
            subpage: None,
            open_menu: None,
            select_anchor: Default::default(),
            host_picker_open: false,
            host_scope: None,
            flashed_row: None,
            flashed_item: None,
            reveal_scroll: std::cell::RefCell::new(None),
            control_bounds: None,
            flash_timer: None,
            narrow_page: false,
            body_width: 576.,
            row_scale: 1.,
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
            agent_dialog: None,
            agent_key: None,
            agent_proxy: None,
            add_agent_color: "teal",
            add_agent_error: None,
            rename_agent_open: false,
            confirm_remove_agent: false,
            publishing_token: None,
            proxy_editors: Default::default(),
            inputs_locale_zh: None,

            language: LanguagePref::System,
            color_mode: ColorMode::System,
            color_theme: "kettu".to_owned(),
            theme_mix: serde_json::json!({}),
            last_theme_dark: None,
            last_theme_zh: None,
            always_reduce_motion: false,
            background_motion: false,
            trust_in_kettu_look: false,
            launch_at_login: false,
            restore_last_session: true,
            auto_resume_after_update: true,
            keep_in_tray: false,
            minimize_on_close: false,
            confirm_quit: true,
            scratch_session_subdirs: true,

            effort_style: EffortStyle::Dial,
            effort_preview: EffortLevel::Max,
            effort_ambient_glow: false,
            effort_translated: false,
            app_icon_style: AppIcon::Kettu,
            mac_sync_app_bundle_icon: false,
            tray_icon_visible: true,
            tray_icon_style: None,
            tray_icon_color: TrayStyle::DEFAULT_COLOR.into(),
            always_on_top: false,
            zoom_pct: 100,
            ui_size: DEFAULT_UI_SIZE,
            text_size: DEFAULT_TEXT_SIZE,
            code_size: DEFAULT_CODE_SIZE,
            code_ligatures: false,
            fonts: Default::default(),
            plugin_positions: Default::default(),
            tray_widgets: Vec::new(),
            project_sort: Default::default(),
            toolbar: Toolbar::default(),
            sidebar_order: SidebarPage::ALL,
            appearance: Default::default(),
            activity_sidebar: false,
            hover_open_sidebar: true,
            sidebar_auto_follow: true,
            sidebar_activity_time: true,
            collapse_empty_panel: false,
            flat_sidebar: false,
            sidebar_pages: [true; 7],

            send_with_enter: true,
            queue_while_running: true,
            restore_cancelled_prompt: false,
            restore_cancelled_attachments: false,
            new_session_list: 0,
            guided_questions: false,
            thinking_mode: 2,
            auto_translate_thoughts: false,
            auto_expand_tools: false,
            auto_expand_tools_mode: 0,
            auto_expand_depth: 1,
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

            test_notification: None,
            sound_preview: None,
            notify_turn_done: true,
            notify_permission: true,
            notify_routines: true,
            notify_failure: true,
            notify_sub_sessions: false,
            notify_bot_work: false,
            notify_updates: true,
            notify_plan_limits: true,
            notify_plugins: true,
            notify_plugin_kinds: std::collections::BTreeMap::new(),
            notify_sound: false,
            notify_sound_always: false,
            notify_sounds: sounds::Sounds::default(),
            dock_badge: true,
            notification_island: true,

            shortcuts: ShortcutsState::default(),

            use_kettu_cloud: true,
            marketplace_catalog: false,
            browser: Default::default(),
            browser_open_links_in: Default::default(),
            browser_sites: Default::default(),
            browser_confirm_links: true,

            remote_access: false,
            remote_desktop: RemoteDesktopPrefs::default(),
            this_computer_name: ComputerName::default(),
            custom_host_name: None,
            default_agent_id: Some("codex".into()),
            use_last_agent: true,
            last_used_agent: None,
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
            reply_cards: "auto".to_owned(),
            light_model: LightModelPref::Small,
            localize_upstream_titles: true,
            session_title_constraints: String::new(),
            thinking_translation_model: ThinkingModelPref::Follow,
            plan_limit_fallback: false,
            pi_permission_modes: false,
            auto_switch_account_on_limit: false,
            auto_archive_finished_sessions: true,
            idle_release: IdleReleaseMode::Auto,
            idle_out_of_view: 5,
            idle_in_view: 30,
            idle_limit: None,
            idle_compact: false,
            started_working: None,
            started_reports: None,
            started_unarchived: None,
            harness: Default::default(),
            workflow: Default::default(),
            workflow_editor: Default::default(),
            bot_policy: Default::default(),
            bot_limit: Default::default(),
            bot_auto_archive: false,
            git_background_fetch: false,
            new_session_workspace: 0,
            autofix_max_failures: 3,
            autofix_input: None,
            _autofix_subscription: None,
            autofix_invalid: false,
            terminal_font_family: None,
            terminal_font_size: 13,
            terminal_ctrl_c_copy: false,
            ssh_enabled: false,
            strict_command_guard: false,
            computer_use_enabled: false,
            computer_use_remote_agent: false,
            computer_use_pause_on_use: true,
            computer_stop_shortcut: String::new(),
            computer_stop_recording: false,
            agent_passwords: false,
            artifacts_builtin_mcp: true,
            artifacts_mirror_workspace: false,
            usage_local_scan: true,
            usage_sidebar_mode: 0,
            usage_show_left: false,
            usage_composer_pills: [true, true, false, false, false],
            usage_token_unit: TokenUnit::Compact,
            preview_cleared_logs: std::collections::HashSet::new(),
            confirmation: None,
            release: Default::default(),
            auto_update_extensions: true,
            check_agents: true,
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
            &self.proxy_editors[0].url,
            &self.proxy_editors[0].bypass,
            &self.proxy_editors[1].url,
            &self.proxy_editors[1].bypass,
            &self.autofix_input,
            &self.bot_limit.input,
            &self.workflow_editor.model,
            &self.workflow_editor.pin_model,
            &self.workflow_editor.effort,
        ]
        .into_iter()
        .flatten()
        .chain(self.publishing_token.iter().map(|field| &field.input))
        .chain(self.agent_dialog.iter().map(|form| form.key_input()))
        .chain(self.agent_key.iter().map(|dialog| &dialog.field.input))
        .chain(
            self.agent_proxy
                .iter()
                .flat_map(|editor| editor.fields_for_ime()),
        )
        .any(|input| {
            let state = input.read(cx);
            state.focus_handle(cx).is_focused(window) && state.is_composing()
        })
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn search_field(&self) -> Entity<InputState> {
        self.search_input
            .as_ref()
            .expect("settings search is mounted")
            .clone()
    }

    pub(crate) fn search_query(&self) -> &str {
        &self.search_text
    }

    pub(crate) fn focus_active_nav(&self, window: &mut Window, cx: &mut gpui::App) {
        if let Some(focus) = &self.active_nav_focus {
            focus.focus(window, cx);
        }
    }

    pub(crate) fn has_settings_overlay_focus(&self, window: &Window, cx: &gpui::App) -> bool {
        self.confirmation.is_some()
            || self.host_picker_open
            || self.open_menu.is_some()
            || !self.search_text.is_empty()
            || self
                .search_input
                .as_ref()
                .is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window))
    }

    pub(crate) fn consume_escape(&mut self, window: &mut Window, cx: &mut gpui::App) -> bool {
        if self.close_confirmation(window, cx) {
            return true;
        }
        if self.cancel_bot_limit(window, cx) {
            return true;
        }
        if let Some(input) = &self.autofix_input
            && input.read(cx).focus_handle(cx).is_focused(window)
        {
            let saved = self.autofix_max_failures.to_string();
            self.autofix_invalid = false;
            input.update(cx, |state, cx| state.set_value(saved, window, cx));
            window.blur(cx);
            return true;
        }
        let focused = self
            .search_input
            .as_ref()
            .is_some_and(|search| search.read(cx).focus_handle(cx).is_focused(window));
        let close_select = self.open_menu.is_some() && !self.host_picker_open;
        match self.escape_action(focused) {
            SettingsEscape::Consumed if close_select => {
                self.select_anchor.restore_focus(window, cx)
            }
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
                self.focus_active_nav(window, cx);
            }
            SettingsEscape::Dismiss => return false,
        }
        true
    }

    fn escape_action(&mut self, search_focused: bool) -> SettingsEscape {
        if self.recording_shortcut() {
            self.cancel_recording();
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
        if self.harness.cancel() {
            return SettingsEscape::Consumed;
        }
        if self.add_agent_open || self.rename_agent_open || self.confirm_remove_agent {
            self.add_agent_open = false;
            self.add_agent_error = None;
            self.rename_agent_open = false;
            self.confirm_remove_agent = false;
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

    pub(crate) fn cancel_recording(&mut self) {
        self.computer_stop_recording = false;
        self.shortcuts.cancel_recording();
    }

    pub(crate) fn recording_shortcut(&self) -> bool {
        self.computer_stop_recording || self.shortcuts.recording.is_some()
    }

    pub(crate) fn open_section(&mut self, section: SectionId) {
        self.confirmation = None;
        if section != SectionId::Advanced {
            self.clear_network_inputs();
        }
        if section != SectionId::Artifacts {
            self.publishing_token = None;
        }
        // Explicit navigation (including history and global search) leaves the results page.
        // The input owns the query and any IME preedit, so start with a fresh field.
        if !self.search_text.is_empty() {
            self.search_text.clear();
            self._search_sub = None;
            self.search_input = None;
        }
        self.harness.clear_detail();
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
        self.flashed_item = None;
        self.cancel_recording();
        self.scroll_epoch += 1;
    }

    pub(crate) fn sync_typography_to_theme(&self, theme: &mut Theme) {
        let base_ui = f32::from(self.ui_size.clamp(UI_SIZE_MIN, UI_SIZE_MAX));
        // Thread prose tracks one pixel below the composer text size preset (15 -> 14).
        let base_prose = f32::from(
            self.text_size
                .clamp(TEXT_SIZE_MIN, TEXT_SIZE_MAX)
                .saturating_sub(1),
        );
        let factor = f32::from(self.zoom_pct) / 100.0;
        let (ui, prose) = self.theme_text_sizes(theme.dark, base_ui, base_prose);
        theme.ui = (ui * factor * 2.0).round() / 2.0;
        theme.prose = (prose * factor * 2.0).round() / 2.0;
    }

    pub(crate) fn follow_mode(&self) -> gpui::FollowMode {
        gpui::FollowMode::Tail
    }

    pub(crate) fn ui_family(&self) -> &'static str {
        #[cfg(target_os = "windows")]
        const DEFAULT_UI_FONT: &str = "Segoe UI";
        #[cfg(not(target_os = "windows"))]
        const DEFAULT_UI_FONT: &str = "Inter";
        self.font_family("ui", DEFAULT_UI_FONT)
    }

    pub(crate) fn prose_family(&self) -> &'static str {
        #[cfg(target_os = "windows")]
        const DEFAULT_PROSE_FONT: &str = "Segoe UI";
        #[cfg(not(target_os = "windows"))]
        const DEFAULT_PROSE_FONT: &str = "Inter";
        self.font_family("prose", DEFAULT_PROSE_FONT)
    }

    pub(crate) fn code_family(&self) -> &'static str {
        self.font_family("code", "JetBrains Mono")
    }

    pub(crate) fn terminal_family(&self) -> gpui::SharedString {
        self.terminal_font_family
            .clone()
            .map_or_else(|| self.code_family().into(), gpui::SharedString::from)
    }

    pub(crate) fn code_px(&self) -> f32 {
        let base = f32::from(self.code_size.clamp(CODE_SIZE_MIN, CODE_SIZE_MAX));
        let factor = f32::from(self.zoom_pct) / 100.0;
        (self.theme_code_size(base) * factor * 2.0).round() / 2.0
    }

    pub(crate) fn row_state(&self) -> RowState<'_> {
        RowState {
            flashed: self.flashed_row,
            flashed_item: self.flashed_item.as_deref(),
            focused: None,
            reveal_scroll: &self.reveal_scroll,
            control_bounds: self.control_bounds.as_ref(),
            narrow: self.narrow_page,
            scale: self.row_scale,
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
    ui_scale: f32,
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    nav_width: f32,
    content_width: f32,
    compact: bool,
}

impl SettingsLayout {
    fn new(width: f32, height: f32, title_bar: f32, ui_scale: f32) -> Self {
        let compact = width < 760.;
        let dialog_width = (width - if compact { 24. } else { 64. }).clamp(0., 1060. * ui_scale);
        let (top, bottom) = if !compact {
            (56., 56.)
        } else if title_bar > 0. {
            (title_bar + 12., 12.)
        } else {
            (24., 24.)
        };
        // At high zoom leave the controls at least three fifths of the dialog.
        let nav_width =
            ((if compact { 184. } else { 236. }) * ui_scale).min((dialog_width * 0.4).floor());
        Self {
            ui_scale,
            left: (width - dialog_width) / 2.,
            top,
            width: dialog_width,
            height: (height - top - bottom).max(0.),
            nav_width,
            content_width: (dialog_width - nav_width - SCROLLBAR_WIDTH).max(0.),
            compact,
        }
    }

    // The wider installed-program and archive lists share the other pages'
    // starting position. Only the space after that margin is available.
    fn body_bounds(&self, max_width: f32) -> (f32, f32, f32) {
        let left = ((self.content_width - 640. * self.ui_scale) / 2.).max(0.);
        let width = (self.content_width - left).min(max_width * self.ui_scale);
        let padding = if self.content_width <= 600. { 16. } else { 32. };
        (left, width, padding)
    }
}

fn nav_index(section: SectionId) -> usize {
    // The host picker is a separate scroll child between the first two groups.
    section.index() + usize::from(section.index() >= HOST_PICKER_INDEX)
}

// Snap cumulative edges so rounding 30px rows and 1px gaps cannot compound down the list.
fn nav_row_metrics(index: usize, scale: f32, ui_scale: f32) -> (f32, f32) {
    let row_h = (30. * ui_scale).round();
    let top = index as f32 * (row_h + 1.);
    let snap = |y: f32| (y * scale).round();
    let gap = if index == 0 {
        0.
    } else {
        (snap(top) - snap(top - 1.)) / scale
    };
    let height = (snap(top + row_h) - snap(top)) / scale;
    (gap, height)
}

#[derive(Default)]
struct NavHover {
    row: Cell<Option<SectionId>>,
    fill: crate::ui::motion::GlideFill,
    opacity: Cell<Option<crate::ui::motion::Tween<{ ALL_SECTIONS.len() }>>>,
}

fn settings_entrance(
    key: (&'static str, usize),
    duration_ms: f32,
    t: Theme,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> f32 {
    let start = window.use_keyed_state(key, cx, |_, _| Instant::now());
    if t.reduce_motion {
        return 1.;
    }
    let elapsed = start.read(cx).elapsed().as_secs_f32() * 1000.;
    if elapsed >= duration_ms {
        return 1.;
    }
    window.request_animation_frame();
    crate::shell::glide::bezier(elapsed / duration_ms, [0.22, 1., 0.36, 1.])
}

struct SidebarSearch<'a> {
    hover: Rc<NavHover>,
    opacity: [f32; ALL_SECTIONS.len()],
    scale: f32,
    focus: &'a [FocusHandle],
    input: &'a Entity<InputState>,
    query: &'a str,
    searching: bool,
    results: &'a SearchResults,
}

impl Workbench {
    pub(crate) fn focus_settings_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.live_hosts.topology.open
            || self.settings.confirmation.is_some()
            || self.live_settings.agents_extra.google.is_some()
            || self.settings.agent_key.is_some()
            || self.settings.agent_dialog.is_some()
            || self.live_hosts.add_open
            || self.live_hosts.workspaces.dialog_open()
            || self.migration_dialog_open()
            || self.live_memory.dialog_open()
            || self.host_route_focus().is_some()
            || self.sync_dialog_focus().is_some()
            || self.settings.recording_shortcut()
            || self.settings.open_menu.is_some()
            || self.settings.host_picker_open
            || self.settings.is_composing(window, cx)
        {
            return;
        }
        let (search_input, _) = self.ensure_settings_inputs(window, cx);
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
        self.discard_stale_notes();
        self.discard_stale_browser_update();
        self.close_catalog_editors(Some(self.settings.section), window, cx);
        if self.live.is_some() {
            self.sync_live_settings(cx);
        }
        let (search_input, title_input) = self.ensure_settings_inputs(window, cx);
        if self.settings.subpage != Some(SubPage::ProblemReport) {
            self.clear_report_editor(cx);
        }

        let t = self.theme;
        let layout = SettingsLayout::new(width, height, crate::layout::TITLE_ROW, t.ui_scale());
        let right_w = layout.content_width;
        let narrow_page = right_w <= 600.;
        self.settings.narrow_page = narrow_page;
        let page_scroll =
            window.use_keyed_state(("settings-page", self.settings.scroll_epoch), cx, |_, _| {
                ScrollHandle::new()
            });
        let page_scroll = page_scroll.read(cx).clone();
        #[cfg(feature = "visual-tests")]
        if self.settings.section == SectionId::Appearance {
            self.track_fixture_themes(&page_scroll);
        }
        if self.settings.flashed_row.is_some() && self.settings.flash_timer.is_none() {
            self.settings
                .reveal_scroll
                .replace(Some(page_scroll.clone()));
        }

        let query_str = search_input.read(cx).value().to_string();
        self.settings.search_text.clone_from(&query_str);
        let searching = !query_str.trim().is_empty();
        let mut results = search_catalog(&query_str, self.live.is_some());
        if searching {
            self.search_installed_settings(&query_str, &mut results, cx);
        }

        let current = self.settings.section;
        let max_width = if searching {
            640.
        } else if self.settings.subpage == Some(SubPage::ArchivedSessions) {
            800.
        } else {
            current.max_width()
        };
        let (body_left, body_width, pad_x) = layout.body_bounds(max_width);
        self.settings.body_width = (body_width - 2. * pad_x).max(0.);
        self.settings.row_scale = window.scale_factor();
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
        } else if matches!(
            self.settings.subpage,
            Some(SubPage::HostDetail(_) | SubPage::DeviceDetail(_))
        ) {
            "settings-computer-detail"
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

        let hover =
            window.use_keyed_state(
                "settings-nav-hover",
                cx,
                |_, _| Rc::new(NavHover::default()),
            );
        let hover = hover.read(cx).clone();
        let target = results
            .per_section
            .map(|count| if searching && count == 0 { 0.42 } else { 1. });
        let now = cx.background_executor().now();
        let mut fade = hover
            .opacity
            .get()
            .unwrap_or_else(|| crate::ui::motion::Tween::new(target, now));
        let (opacity, fading) =
            fade.sample(target, now, 140., [0.25, 0.1, 0.25, 1.], t.reduce_motion);
        hover.opacity.set(Some(fade));
        if fading {
            window.request_animation_frame();
        }
        let left_nav = self.render_settings_sidebar(
            layout.nav_width,
            layout.compact,
            SidebarSearch {
                hover,
                opacity,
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
        let mut search_navigation = None;
        let control_bounds = Rc::new(controls::ControlBounds::default());
        self.settings.control_bounds = Some(control_bounds.clone());
        let page_content = if self.live.is_some()
            && !self.live_settings.loaded()
            && (searching || current != SectionId::About)
        {
            local::connection(self, cx)
        } else if searching {
            let nav = results::Navigation::new(
                self.settings.scroll_epoch,
                results.hits.len(),
                &page_scroll,
                window,
                cx,
            );
            let page = self.render_search_results_page(&query_str, &results, &nav, window, cx);
            search_navigation = Some(nav);
            page
        } else if self.settings.trust_in_kettu_look
            && themes::custom()
            && matches!(
                current,
                SectionId::Account
                    | SectionId::Hosts
                    | SectionId::Remote
                    | SectionId::SshServers
                    | SectionId::Providers
                    | SectionId::Permissions
                    | SectionId::Updates
            )
        {
            themes::protected(|| {
                let page = if self.settings.host_scope.is_some() && HOST_SECTIONS.contains(&current)
                {
                    self.render_scoped_settings(window, cx)
                } else {
                    self.render_active_section_page(&title_input, window, cx)
                };
                page.bg(t.c("bg-app"))
                    .text_color(t.c("shell-ink"))
                    .font_family("Inter")
            })
        } else if self.settings.host_scope.is_some() && HOST_SECTIONS.contains(&current) {
            self.render_scoped_settings(window, cx)
        } else {
            self.render_active_section_page(&title_input, window, cx)
        };
        self.settings.control_bounds = None;

        // Async sections may render a loading card before the target exists.
        // Begin timing the flash only when the row consumed the scroll request.
        if self.settings.flashed_row.is_some()
            && self.settings.flash_timer.is_none()
            && self.settings.reveal_scroll.borrow().is_none()
        {
            self.time_setting_flash(cx);
        }
        self.settings.reveal_scroll.take();

        let dialog_in = settings_entrance(("settings-dialog-in", 0), 260., t, window, cx);
        // Search resets the scroll handle on each edit. Only animate entry into results.
        let page_key = if searching {
            usize::MAX
        } else {
            self.settings.scroll_epoch
        };
        let body_in = settings_entrance(("settings-body-in", page_key), 220., t, window, cx);
        let (pt_y, pb_y) = if narrow_page { (36., 40.) } else { (40., 48.) };
        let body_col = col()
            .opacity(body_in)
            .w(px(body_width))
            .ml(px(body_left))
            .pt(px(pt_y))
            .pb(px(pb_y))
            .px(px(pad_x));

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
                    .child(crate::ui::motion::Translate {
                        offset: gpui::point(px(0.), px(4. * (1. - body_in))),
                        child: body_col.child(page_content).into_any_element(),
                    }),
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
                                this.settings.open_menu = None;
                                this.settings.host_picker_open = false;
                                this.close_settings(window, cx);
                            }))
                            .child(icon("Cancel01Icon", 16., t.c("shell-muted"))),
                    ),
            );

        let topology = self.topology_overlay(window, cx);
        let mut alert = themes::secure_dialog(|| self.settings_alert(cx));
        let dialog = row()
            .id("kettu-settings-dialog")
            .key_context("SettingsDialog")
            .track_focus(&dialog_focus)
            .role(gpui::Role::Dialog)
            .aria_label(t.tr("Settings", "设置"))
            .capture_key_down(
                cx.listener(move |this, ev: &gpui::KeyDownEvent, window, cx| {
                    let key = &ev.keystroke;
                    if !matches!(key.key.as_str(), "tab" | "up" | "down" | "home" | "end")
                        || key.modifiers.control
                        || key.modifiers.alt
                        || key.modifiers.platform
                        || this.settings.recording_shortcut()
                        || crate::keys::is_ime_preedit(key)
                        || this.settings.is_composing(window, cx)
                        || this.sync_dialog_composing(cx)
                    {
                        return;
                    }
                    if key.key != "tab" {
                        if let Some(nav) = &search_navigation
                            && !key.modifiers.shift
                            && this.settings.open_menu.is_none()
                            && !this.settings.host_picker_open
                            && nav.navigate(
                                &key.key,
                                &search_input.read(cx).focus_handle(cx),
                                window,
                                cx,
                            )
                        {
                            window.prevent_default();
                            cx.stop_propagation();
                            cx.notify();
                        }
                        return;
                    }
                    select::dismiss_for_tab(this, window, cx);
                    if this.cycle_report_dialog(key.modifiers.shift, window, cx)
                        || this.cycle_installed_notes(key.modifiers.shift, window, cx)
                        || this.settings.cycle_confirmation(window, cx)
                        || this.cycle_google_login(key.modifiers.shift, window, cx)
                        || this.cycle_agent_key(key.modifiers.shift, window, cx)
                        || this.cycle_agent_dialog(key.modifiers.shift, window, cx)
                        || this.cycle_memory_dialog(key.modifiers.shift, window, cx)
                    {
                        window.prevent_default();
                        cx.stop_propagation();
                        return;
                    }
                    if let Some(scope) = this
                        .computer_files_focus()
                        .or(this.host_route_focus())
                        .or(this.sync_dialog_focus())
                        .or(this.browser_update_focus())
                        .or(this.live_hosts.add_focus.as_ref())
                    {
                        if key.modifiers.shift {
                            window.focus_prev(cx);
                        } else {
                            window.focus_next(cx);
                        }
                        if !scope.contains_focused(window, cx) {
                            scope.focus(window, cx);
                            window.focus_next(cx);
                        }
                        window.prevent_default();
                        cx.stop_propagation();
                        cx.notify();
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
                    } else if let Some(nav) = &search_navigation {
                        nav.reveal_focused(window);
                    } else if !searching
                        && !close_focus.is_focused(window)
                        && !search_input.read(cx).focus_handle(cx).is_focused(window)
                    {
                        this.settings.flashed_row = None;
                        this.settings.flashed_item = None;
                        // The page applies its offset before its children are prepainted.
                        // Resolve the new tab stop while its frame's bounds are still current.
                        if !control_bounds.reveal_focused(&page_scroll, window, cx)
                            && current == SectionId::Shortcuts
                        {
                            this.settings
                                .reveal_scroll
                                .replace(Some(page_scroll.clone()));
                        }
                    }
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .occlude()
            .absolute()
            .top(px(layout.top))
            .opacity(dialog_in)
            .left(px(layout.left))
            .w(px(layout.width))
            .h(px(layout.height))
            .items_stretch()
            .font(self.settings.ui_font())
            .rounded(px(themes::radius("radius-modal", 12.) * 4. / 3.))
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
                    .rounded(px(themes::radius("radius-modal", 12.) * 4. / 3.))
                    .border(px(0.5))
                    .border_color(t.c("shell-line-strong")),
            )
            .when(topology.is_none(), |el| el.children(alert.take()))
            .children(themes::secure_dialog(|| self.sync_dialog(cx)))
            .children(self.add_computer_dialog(window, cx))
            .children(self.host_route_dialog(cx))
            .children(self.workspace_dialog(cx))
            .children(self.computer_files_dialog(window, cx))
            .when(
                !searching
                    && self.settings.host_scope.is_none()
                    && self.settings.section == SectionId::Memory
                    && self.live_memory.dialog_open(),
                |el| el.child(self.memory_dialog_overlay(layout.width, layout.height, cx)),
            )
            .children(self.migration_dialog_overlay(window, cx))
            .children(themes::secure_dialog(|| {
                self.add_agent_dialog(layout.width, layout.height, cx)
            }))
            .children(themes::secure_dialog(|| {
                self.agent_key_dialog(layout.width, layout.height, cx)
            }))
            .children(themes::secure_dialog(|| {
                self.google_login_dialog(layout.width, layout.height, cx)
            }))
            .children(themes::secure_dialog(|| {
                self.installed_notes_dialog(layout.width, layout.height, cx)
            }))
            .children(themes::secure_dialog(|| {
                self.browser_update_dialog(layout.width, layout.height, cx)
            }))
            .children(themes::secure_dialog(|| {
                self.report_dialog(layout.width, layout.height, cx)
            }))
            .into_any_element();
        let dialog = crate::ui::motion::Translate {
            offset: gpui::point(px(0.), px(-6. * (1. - dialog_in))),
            child: dialog,
        }
        .into_any_element();
        let Some(topology) = topology else {
            return dialog;
        };
        // The graph spans the workbench. A disconnect confirmation still belongs above it.
        div()
            .key_context("SettingsDialog")
            .absolute()
            .inset_0()
            .font(self.settings.ui_font())
            .capture_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, window, cx| {
                let key = &ev.keystroke;
                if key.key != "tab"
                    || crate::keys::is_ime_preedit(key)
                    || this.live_hosts.topology.search_composing(cx)
                {
                    return;
                }
                if !this.settings.cycle_confirmation(window, cx)
                    && let Some(scope) = this.live_hosts.topology.focus.as_ref()
                {
                    if key.modifiers.shift {
                        window.focus_prev(cx);
                    } else {
                        window.focus_next(cx);
                    }
                    if !scope.contains_focused(window, cx) {
                        scope.focus(window, cx);
                    }
                }
                window.prevent_default();
                cx.stop_propagation();
            }))
            .child(dialog)
            .child(topology)
            .children(alert)
            .into_any_element()
    }

    fn ensure_settings_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<InputState>, Entity<InputState>) {
        let t = self.theme;
        let search_ph = t.setting("page.search");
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
        let name_ph = t.setting("agents.add.namePlaceholder");
        if self.settings.agent_name_input.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(name_ph));
            self.settings.agent_name_input = Some(input);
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
        self.settings.publishing_token = None;
        self.commit_network_inputs(cx);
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
            .flex_none()
            .h(px(32. * t.ui_scale()))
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
                        .text_size(px(11. * t.ui_scale()))
                        .text_color(t.c("shell-faint"))
                        .child(find_hint),
                )
            })
            .when(!query_str.is_empty(), |el| {
                el.child(
                    row()
                        .id("btn-clear-settings-search")
                        .role(gpui::Role::Button)
                        .aria_label(t.setting("page.clearSearch"))
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(|s| {
                            s.shadow(vec![
                                controls::css_shadow(0., 0., t.c("focus-ring-color"))
                                    .spread_radius(px(1.5)),
                            ])
                        })
                        .flex_none()
                        .cursor_pointer()
                        .size(px(32.))
                        .m(px(-7.))
                        .justify_center()
                        .rounded(px(99.))
                        .group("settings-clear")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.settings.flashed_row = None;
                            search_for_clear.update(cx, |state, cx| {
                                state.clean(window, cx);
                                state.focus(window, cx);
                            });
                            cx.notify();
                        }))
                        .child(
                            row()
                                .size(px(18.))
                                .justify_center()
                                .rounded(px(99.))
                                .bg(t.c("shell-chip"))
                                .group_hover("settings-clear", |s| s.bg(t.c("shell-chip-hover")))
                                .child(icon("Cancel01Icon", 11., t.c("shell-muted"))),
                        ),
                )
            });

        let host_picker = self.settings_host_picker(&search.focus[HOST_PICKER_INDEX], cx);

        let mut nav_list = col()
            .id("settings-nav-scroll")
            .role(gpui::Role::Navigation)
            .aria_label(t.setting("page.sections"))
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
                    .text_size(px(14. * t.ui_scale()))
                    .line_height(px(20. * t.ui_scale()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("shell-ink"))
                    .child(t.setting("page.title")),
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
                    .id("settings-nav-layer")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .ml(px(nav_pl - NAV_LIST_PADDING))
                    .mr(px(nav_pr - NAV_LIST_PADDING))
                    .child(search.hover.fill.layer(crate::ui::motion::Fill::Sidebar, t))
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
        let (gap, height) = nav_row_metrics(sec.index(), search.scale, t.ui_scale());
        let hover = search.hover.clone();
        let mark = if hit_count == 0 {
            local::system::navigation_mark(self, sec)
        } else {
            None
        };
        let hovered = hover.row.get() == Some(sec);
        let fg = t.c(if active || hovered {
            "shell-ink"
        } else {
            "shell-row"
        });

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
            .rounded(px(themes::radius("sidebar-item-radius", 8.)))
            .when(active, |s| s.bg(t.c("shell-select")))
            .when(!active && hovered, |s| s.child(hover.fill.target()))
            .on_hover(cx.listener(move |_, &over, _, cx| {
                if over || hover.row.get() == Some(sec) {
                    hover.row.set(over.then_some(sec));
                    cx.notify();
                }
            }))
            .opacity(search.opacity[sec.index()])
            .on_click(cx.listener(move |this, _, window, cx| {
                this.live_ssh.close_page();
                this.leave_settings_archives(cx);
                this.settings.open_section(sec);
                if sec == SectionId::Storage && this.settings.host_scope.is_none() {
                    this.open_migration(window, cx);
                }
                cx.notify();
            }))
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .gap(px(8.))
                    .child(icon(sec.icon(), 15., fg))
                    .child(
                        div()
                            .text_size(px(t.ui))
                            .line_height(px(20. * t.ui_scale()))
                            .font_weight(if active {
                                crate::ui::text_medium(sec.title(t))
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(fg)
                            .truncate()
                            .child(sec.title(t)),
                    ),
            )
            .when_some(mark, |el, (hint, mark)| {
                el.aria_description(hint.clone())
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(hint.clone()).build(window, cx)
                    })
                    .child(mark)
            })
            .when(searching && hit_count > 0, |el| {
                let count = div()
                    .flex_shrink_0()
                    .mr(px(4.))
                    .text_size(px(12. * t.ui_scale()))
                    .text_color(t.c("shell-faint"))
                    .child(hit_count.to_string());
                el.aria_description(hit_count.to_string())
                    .child(crate::ui::motion::enter(
                        count,
                        ("settings-nav-count", hit_count),
                        (0., 0.),
                        200,
                        t,
                    ))
            })
    }

    fn render_active_section_page(
        &mut self,
        title_input: &Entity<InputState>,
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
            SectionId::Appearance => client_pages::render_appearance_page(self, window, cx),
            SectionId::Layout => appearance::render_layout_page(self, window, cx),
            SectionId::Conversation => {
                client_pages::render_conversation_page(self, title_input, window, cx)
            }
            SectionId::Notifications => client_pages::render_notifications_page(self, cx),
            SectionId::Shortcuts => render_shortcuts_page(self, window, cx),
            SectionId::Browser => local::browser(self, cx),
            SectionId::Account if self.settings.subpage == Some(SubPage::CloudSync) => {
                self.render_live_cloud_sync(cx)
            }
            SectionId::Account => self.render_live_account(cx),
            SectionId::Hosts => self.render_live_hosts_settings(window, cx),
            SectionId::Agents => {
                agents_page::render_preview_agents_page(self, title_input, window, cx)
            }
            SectionId::Roles => self.render_live_roles_settings(window, cx),
            SectionId::Harnesses => harnesses::render(self, &[], cx),
            SectionId::Providers => self.render_live_providers_settings(window, cx),
            SectionId::Memory => self.render_live_memory_settings(window, cx),
            SectionId::Workflows => workflows::render(self, window, cx),
            SectionId::Devtools => local::devtools::render(self, window, cx),
            SectionId::Artifacts => host_pages::render_artifacts_page(self, cx),
            SectionId::Remote => self.render_live_access_settings(window, cx),
            SectionId::SshServers => self.render_live_ssh_section(window, cx),
            SectionId::Permissions => host_pages::render_permissions_page(self, cx),
            SectionId::Storage => host_pages::render_storage_page(self, window, cx),
            SectionId::Advanced => local::system::advanced(self, window, cx),
            SectionId::Updates => local::system::updates(self, cx),
            SectionId::About => local::system::about(self, cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_dialog_reserves_native_title_and_scrollbar_space() {
        let compact = SettingsLayout::new(640., 600., 40., 1.);
        assert!(compact.compact);
        assert_eq!((compact.left, compact.width), (12., 616.));
        assert_eq!((compact.top, compact.height), (52., 536.));
        assert_eq!((compact.nav_width, compact.content_width), (184., 422.));

        let mac = SettingsLayout::new(640., 600., 0., 1.);
        assert_eq!((mac.top, mac.height), (24., 552.));

        let wide = SettingsLayout::new(1280., 820., 40., 1.);
        assert!(!wide.compact);
        assert_eq!((wide.left, wide.width), (110., 1060.));
        assert_eq!((wide.top, wide.height), (56., 708.));
        assert_eq!((wide.nav_width, wide.content_width), (236., 814.));
        assert_eq!(wide.body_bounds(640.), (87., 640., 32.));
        assert_eq!(wide.body_bounds(800.), (87., 727., 32.));
        assert_eq!(compact.body_bounds(800.), (0., 422., 16.));
        let larger = SettingsLayout::new(1600., 920., 40., 1.25);
        assert_eq!((larger.width, larger.nav_width), (1325., 295.));
        assert_eq!(larger.body_bounds(640.), (110., 800., 32.));
        assert_eq!(larger.body_bounds(800.), (110., 910., 32.));
        for width in [640., 760., 1024.] {
            let zoomed = SettingsLayout::new(width, 600., 40., 32. / 13.);
            assert!(zoomed.content_width >= 360.);
            assert_eq!(
                zoomed.content_width + zoomed.nav_width + SCROLLBAR_WIDTH,
                zoomed.width
            );
        }
    }

    #[test]
    fn live_search_keeps_all_sections_and_supports_the_global_shortcut() {
        assert!(live_shortcut("toggleWindow"));
        assert!(live_shortcut("captureArea"));
        assert!(!live_shortcut("unknown-action"));
        assert!(live_shortcut("toggleSwarm"));
        assert!(!search_catalog("global hotkey", false).hits.is_empty());
        assert!(
            search_catalog("global hotkey", true)
                .hits
                .iter()
                .any(|hit| hit.row_id == "shortcut-global-toggle")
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
                let (gap, height) = nav_row_metrics(index, scale, 1.);
                accumulated += (gap * scale).round() + (height * scale).round();
                assert_eq!(accumulated, ((index as f32 * 31. + 30.) * scale).round());
            }
        }
        assert_eq!(nav_row_metrics(2, 1., 1.25), (1., 38.));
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
            section: SectionId::Agents,
            host_picker_open: true,
            ..Settings::default()
        };
        assert_eq!(
            settings.escape_action(false),
            SettingsEscape::FocusHostPicker
        );
        assert!(!settings.host_picker_open);
        assert_eq!(settings.section, SectionId::Agents);
        assert_eq!(nav_index(SectionId::Agents), HOST_PICKER_INDEX + 1);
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
