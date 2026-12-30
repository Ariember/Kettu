//! GPUI owns edits and presentation. The live host validates, applies and persists
//! the projected subset of desktop settings from the shared settings schema.
use crate::{
    Options, Page, Theme, Workbench,
    settings::{
        CODE_SIZE_MAX, CODE_SIZE_MIN, ColorMode, DEFAULT_CODE_SIZE, DEFAULT_TEXT_SIZE,
        DEFAULT_UI_SIZE, EffortStyle, IdleReleaseMode, LanguagePref, LightModelPref, SHORTCUT_DEFS,
        Settings, TEXT_SIZE_MAX, TEXT_SIZE_MIN, ThinkingModelPref, TokenUnit, TurnUsageDisplay,
        UI_SIZE_MAX, UI_SIZE_MIN,
    },
};
use gpui::{Context, Window};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};

mod agents;
mod board_view;
pub(crate) mod browser;
mod close;
mod computer;
mod desktop;
pub(crate) mod developer;
mod google;
pub(crate) mod hotkeys;
mod onboarding;
mod positions;
pub(crate) use positions::Positions;
pub(crate) mod preferences;
pub(crate) mod publishing;
mod split;
pub(crate) mod system;
mod terminal_dock;
mod updates;

pub(crate) use agents::*;
use board_view::LiveBoardViewState;
#[cfg(windows)]
pub(crate) use desktop::windows::{
    hide_native_window, native_hwnd, show_native_window, windows_icon,
};
pub(crate) use google::{GoogleDialog, GoogleSignIn, GoogleStep};
pub(crate) use onboarding::LiveOnboardingStep;
use onboarding::{LiveOnboardingState, WireOnboarding};
use split::LiveSplitState;
use terminal_dock::LiveTerminalDockState;

const PAGES: [&str; 6] = [
    "overview",
    "artifacts",
    "routines",
    "marketplace",
    "usage",
    "remoteDesktop",
];
const INDICATORS: [&str; 3] = ["context", "quota", "reset"];
const SIDEBAR: [&str; 4] = ["today", "cost", "limit", "off"];
const ZOOM: [u16; 8] = [80, 90, 100, 110, 125, 150, 175, 200];

pub(crate) fn step_zoom(percent: u16, up: bool) -> u16 {
    if up {
        ZOOM.into_iter().find(|v| *v > percent).unwrap_or(200)
    } else {
        ZOOM.into_iter().rev().find(|v| *v < percent).unwrap_or(80)
    }
}

#[derive(Deserialize)]
#[serde(tag = "mode", rename_all = "camelCase")]
enum WireLightModel {
    Small,
    Session,
    Pinned {
        #[serde(rename = "agentId")]
        agent_id: String,
        model: String,
    },
}

#[derive(Deserialize)]
#[serde(tag = "mode", rename_all = "camelCase")]
enum WireThinkingModel {
    Follow,
    Pinned {
        #[serde(rename = "agentId")]
        agent_id: String,
        model: String,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct General {
    language: LanguagePref,
    #[serde(default)]
    default_agent: Option<String>,
    #[serde(default)]
    default_agent_unset: Option<String>,
    #[serde(default)]
    last_used_agent: Option<String>,
    send_key: String,
    running_send: String,
    pub(super) restore_last_session: bool,
    #[serde(default)]
    open_at_login: bool,
    #[serde(default)]
    background: bool,
    #[serde(default)]
    minimize_on_close: bool,
    #[serde(default = "default_true")]
    tray_icon: bool,
    #[serde(default = "default_new_session_list")]
    new_session_list: String,
    confirm_quit_while_running: bool,
    session_titles: bool,
    prompt_suggestions: bool,
    #[serde(default = "default_reply_cards")]
    reply_cards: String,
    #[serde(default)]
    light_model: Option<WireLightModel>,
    #[serde(default)]
    localize_upstream_titles: bool,
    #[serde(default)]
    session_title_constraints: String,
    #[serde(default)]
    thinking_translation_model: Option<WireThinkingModel>,
    tool_loop_abort_cap: Option<u8>,
    continue_after_limit: bool,
    #[serde(default)]
    auto_switch_account_on_limit: bool,
    #[serde(default = "default_true")]
    auto_archive_finished_sessions: bool,
    #[serde(default)]
    auto_archive_finished_bot_work: bool,
    #[serde(default)]
    pub(super) archive_inactive_days: Option<u16>,
    #[serde(default)]
    pub(super) archive_inactive_confirmed_days: Option<u16>,
    auto_resume_after_update: bool,
    strict_permissions: bool,
    #[serde(default = "default_true")]
    scratch_session_subdirs: bool,
}

fn default_true() -> bool {
    true
}

fn default_ui_size() -> u8 {
    DEFAULT_UI_SIZE
}

fn default_text_size() -> u8 {
    DEFAULT_TEXT_SIZE
}

fn default_code_size() -> u8 {
    DEFAULT_CODE_SIZE
}

fn parse_int_in_range(value: &Value, min: u8, max: u8) -> Option<u8> {
    if let Some(n) = value.as_u64() {
        let n = u8::try_from(n).ok()?;
        return (min..=max).contains(&n).then_some(n);
    }
    if let Some(f) = value.as_f64()
        && f.is_finite()
        && f.fract() == 0.0
        && f >= f64::from(min)
        && f <= f64::from(max)
    {
        return Some(f as u8);
    }
    None
}

fn de_ui_size<'de, D>(deserializer: D) -> Result<u8, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = Option::<Value>::deserialize(deserializer)?;
    Ok(raw
        .as_ref()
        .and_then(|v| parse_int_in_range(v, UI_SIZE_MIN, UI_SIZE_MAX))
        .unwrap_or(DEFAULT_UI_SIZE))
}

fn de_text_size<'de, D>(deserializer: D) -> Result<u8, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = Option::<Value>::deserialize(deserializer)?;
    Ok(match raw.as_ref() {
        Some(Value::String(name)) => match name.as_str() {
            "small" => 14,
            "large" => 16,
            _ => DEFAULT_TEXT_SIZE,
        },
        Some(v) => parse_int_in_range(v, TEXT_SIZE_MIN, TEXT_SIZE_MAX).unwrap_or(DEFAULT_TEXT_SIZE),
        None => DEFAULT_TEXT_SIZE,
    })
}

fn de_code_size<'de, D>(deserializer: D) -> Result<u8, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = Option::<Value>::deserialize(deserializer)?;
    Ok(match raw.as_ref() {
        Some(Value::String(name)) => match name.as_str() {
            "small" => 11,
            "large" => 13,
            _ => DEFAULT_CODE_SIZE,
        },
        Some(v) => parse_int_in_range(v, CODE_SIZE_MIN, CODE_SIZE_MAX).unwrap_or_else(|| {
            match v.as_i64() {
                Some(-1) => 11,
                Some(0) => 12,
                Some(1) => 13,
                _ => DEFAULT_CODE_SIZE,
            }
        }),
        None => DEFAULT_CODE_SIZE,
    })
}

fn default_new_session_list() -> String {
    "sessions".to_owned()
}

fn default_reply_cards() -> String {
    "auto".to_owned()
}

fn normalize_reply_cards(value: &str) -> String {
    match value {
        "ask" => "ask".to_owned(),
        "off" => "off".to_owned(),
        _ => "auto".to_owned(),
    }
}

fn default_auto_expand_depth() -> String {
    "details".to_owned()
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct IdleSessions {
    #[serde(default)]
    release: String,
    #[serde(default = "default_out_of_view")]
    out_of_view: u16,
    #[serde(default = "default_in_view")]
    in_view: u16,
    #[serde(default)]
    limit: Option<u8>,
    #[serde(default)]
    compact: bool,
    #[serde(flatten)]
    compact_policy: IdleCompactPolicy,
}

fn default_out_of_view() -> u16 {
    5
}

fn default_in_view() -> u16 {
    30
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct StartedSessions {
    #[serde(default)]
    working: Option<u16>,
    #[serde(default)]
    reports: Option<u16>,
    #[serde(default)]
    unarchived: Option<u16>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Appearance {
    theme: ColorMode,
    color_theme: Option<String>,
    theme_mix: Option<Value>,
    #[serde(default)]
    trust_in_kettu_look: bool,
    #[serde(default)]
    this_computer_name: crate::settings::ComputerName,
    #[serde(default)]
    app_icon: crate::settings::AppIcon,
    #[serde(default)]
    mac_sync_app_bundle_icon: bool,
    tray_icon_style: Option<crate::settings::TrayStyle>,
    #[serde(default = "default_tray_color")]
    tray_icon_color: String,
    #[serde(default)]
    always_on_top: bool,
    #[serde(default)]
    project_sort: crate::sidebar::ProjectSortMode,
    #[serde(default)]
    tray_widgets: Vec<Value>,
    #[serde(default)]
    sidebar_style: String,
    #[serde(default = "default_true")]
    sidebar_activity_time: bool,
    #[serde(default)]
    sidebar_arrangement: String,
    #[serde(flatten)]
    placement: positions::Placement,
    #[serde(default = "default_ui_size", deserialize_with = "de_ui_size")]
    ui_size: u8,
    #[serde(default = "default_text_size", deserialize_with = "de_text_size")]
    text_size: u8,
    #[serde(default = "default_code_size", deserialize_with = "de_code_size")]
    code_size: u8,
    #[serde(default)]
    code_ligatures: bool,
    conversation_width: String,
    code_block_wrap: bool,
    #[serde(default)]
    code_block_expand: bool,
    zoom: f32,
    sidebar_hover: bool,
    sidebar_auto_follow: bool,
    close_side_panel_with_last_tab: bool,
    sidebar_hidden: Vec<String>,
    fonts: BTreeMap<String, String>,
    effort_glow: bool,
    effort_style: String,
    #[serde(default)]
    effort_translated: bool,
    #[serde(default)]
    model_line: crate::settings::ModelLine,
    #[serde(default = "default_true")]
    new_session_glow: bool,
    #[serde(default)]
    power_saving: bool,
    reduce_motion: String,
    #[serde(default)]
    background_motion: bool,
}

fn default_tray_color() -> String {
    crate::settings::TrayStyle::DEFAULT_COLOR.into()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Thread {
    restore_prompt_on_cancel: bool,
    restore_attachments_on_cancel: bool,
    guided_questions: bool,
    auto_expand_tools: String,
    #[serde(default = "default_auto_expand_depth")]
    auto_expand_depth: String,
    auto_collapse_after_turn: bool,
    #[serde(default = "default_true")]
    outline_summaries: bool,
    prompt_cache_expiry_notice: bool,
    #[serde(default)]
    prompt_cache_drop_notice: bool,
    #[serde(default = "default_true")]
    auto_hide_floating_board: bool,
    confirm_links: bool,
    #[serde(default)]
    open_links_in: crate::links::OpenLinksIn,
    #[serde(default)]
    always_open_in: crate::links::RememberedSites,
    thought_expand: String,
    #[serde(default)]
    auto_translate_thoughts: bool,
    #[serde(default = "default_true")]
    web_link_previews: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Notifications {
    permission: bool,
    turn_ended: bool,
    error: bool,
    #[serde(default = "default_true")]
    routines: bool,
    #[serde(default)]
    sub_sessions: bool,
    #[serde(default)]
    bot_work: bool,
    #[serde(default = "default_true")]
    updates: bool,
    #[serde(default = "default_true")]
    plan_limits: bool,
    #[serde(default = "default_true")]
    plugins: bool,
    #[serde(default)]
    plugin_kinds: BTreeMap<String, crate::settings::PluginNoticeChoice>,
    sound: bool,
    #[serde(default)]
    sound_timing: String,
    #[serde(default)]
    sounds: crate::settings::sounds::Sounds,
    #[serde(default)]
    toast_duration: crate::settings::sounds::ToastDuration,
    badge: bool,
    #[serde(default = "default_true")]
    island: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Shortcuts {
    #[serde(default)]
    toggle_window: String,
    #[serde(default)]
    capture_area: String,
    #[serde(default)]
    capture_area_global: bool,
    #[serde(default)]
    stop_session: String,
    overrides: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Git {
    background_fetch: bool,
    auto_fix_max_failures: Option<u8>,
    #[serde(default)]
    new_session_workspace: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Terminal {
    font_size: u8,
    font_family: Option<String>,
    ctrl_copy_paste: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExtensionUpdates {
    #[serde(flatten)]
    release: crate::settings::update_preferences::Release,
    #[serde(default)]
    auto_update_safe_extensions: bool,
    #[serde(default = "default_true")]
    check_agents: bool,
}

impl Default for ExtensionUpdates {
    fn default() -> Self {
        Self {
            release: Default::default(),
            auto_update_safe_extensions: false,
            check_agents: true,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Usage {
    from_computer: bool,
    sidebar: String,
    limits: String,
    token_unit: String,
    #[serde(default)]
    turn_display: String,
    indicators: Vec<String>,
}

#[derive(Deserialize)]
struct Cloud {
    enabled: bool,
    #[serde(default, rename = "marketplaceCatalog")]
    marketplace_catalog: bool,
}

#[derive(Deserialize)]
pub(super) struct Snapshot {
    #[serde(default, rename = "hostFilter")]
    host_filter: Option<String>,
    #[serde(default, rename = "customHostName")]
    custom_host_name: Option<String>,
    #[serde(default, rename = "piPermissionModes")]
    pi_permission_modes: bool,
    #[serde(default, rename = "computerStopShortcut")]
    computer_stop_shortcut: Option<String>,
    #[serde(default, rename = "notificationBadge")]
    notification_badge: Option<u32>,
    #[serde(default)]
    pub(super) revision: Option<u64>,
    #[serde(default, rename = "lastSession")]
    last_session: Option<String>,
    #[serde(default, rename = "lastProject")]
    last_project: Option<String>,
    #[serde(default, rename = "lastSplit")]
    pub(super) last_split: Option<Value>,
    #[serde(default, rename = "boardView")]
    pub(super) board_view: Option<Value>,
    #[serde(default, rename = "terminalDock")]
    pub(super) terminal_dock: Option<Value>,
    pub(super) general: General,
    #[serde(flatten)]
    agent_rules: updates::AgentRules,
    #[serde(rename = "idleSessions", default)]
    idle_sessions: IdleSessions,
    #[serde(rename = "startedSessions", default)]
    started_sessions: StartedSessions,
    #[serde(default)]
    bots: crate::settings::BotPolicy,
    #[serde(default)]
    workflow: crate::settings::workflows::Policy,
    appearance: Appearance,
    thread: Thread,
    #[serde(default)]
    browser: crate::links::BrowserPrefs,
    notifications: Notifications,
    shortcuts: Shortcuts,
    git: Git,
    terminal: Terminal,
    #[serde(default)]
    updates: ExtensionUpdates,
    usage: Usage,
    cloud: Cloud,
    #[serde(default, rename = "remoteDesktop")]
    remote_desktop: crate::settings::RemoteDesktopPrefs,
    #[serde(default)]
    pub(super) onboarding: Option<WireOnboarding>,
}

impl Snapshot {
    pub(super) fn install(&self, s: &mut Settings) {
        if let Some(shortcut) = &self.computer_stop_shortcut {
            s.computer_stop_shortcut.clone_from(shortcut);
        }
        let g = &self.general;
        s.language = g.language;
        s.default_agent_id = g.default_agent.clone();
        s.use_last_agent = g.default_agent_unset.as_deref() == Some("last");
        s.last_used_agent = g.last_used_agent.clone();
        s.send_with_enter = g.send_key == "enter";
        s.set_running_send(&g.running_send);
        s.restore_last_session = g.restore_last_session;
        s.launch_at_login = g.open_at_login;
        s.keep_in_tray = g.background;
        s.minimize_on_close = g.minimize_on_close;
        s.tray_icon_visible = g.tray_icon;
        s.new_session_list = match g.new_session_list.as_str() {
            "artifacts" => 1,
            "off" => 2,
            _ => 0,
        };
        s.confirm_quit = g.confirm_quit_while_running;
        s.auto_session_titles = g.session_titles;
        s.prompt_suggestions = g.prompt_suggestions;
        s.reply_cards = normalize_reply_cards(&g.reply_cards);
        s.light_model = match &g.light_model {
            Some(WireLightModel::Session) => LightModelPref::Session,
            Some(WireLightModel::Pinned { agent_id, model }) => LightModelPref::Pinned {
                agent_id: agent_id.clone(),
                model: model.clone(),
            },
            _ => LightModelPref::Small,
        };
        s.localize_upstream_titles = g.localize_upstream_titles;
        s.session_title_constraints = g.session_title_constraints.clone();
        s.thinking_translation_model = match &g.thinking_translation_model {
            Some(WireThinkingModel::Pinned { agent_id, model }) => ThinkingModelPref::Pinned {
                agent_id: agent_id.clone(),
                model: model.clone(),
            },
            _ => ThinkingModelPref::Follow,
        };
        self.agent_rules
            .install(s, g.tool_loop_abort_cap, self.idle_sessions.compact_policy);
        s.plan_limit_fallback = g.continue_after_limit;
        s.pi_permission_modes = self.pi_permission_modes;
        s.auto_switch_account_on_limit = g.auto_switch_account_on_limit;
        s.auto_archive_finished_sessions = g.auto_archive_finished_sessions;
        s.bot_auto_archive = g.auto_archive_finished_bot_work;
        s.bot_policy = self.bots;
        s.workflow.clone_from(&self.workflow);
        s.auto_resume_after_update = g.auto_resume_after_update;
        s.strict_command_guard = g.strict_permissions;
        s.scratch_session_subdirs = g.scratch_session_subdirs;
        s.idle_release = match self.idle_sessions.release.as_str() {
            "custom" => IdleReleaseMode::Custom,
            "never" => IdleReleaseMode::Never,
            _ => IdleReleaseMode::Auto,
        };
        s.idle_out_of_view = self.idle_sessions.out_of_view;
        s.idle_in_view = self.idle_sessions.in_view;
        s.idle_limit = self.idle_sessions.limit;
        s.idle_compact = self.idle_sessions.compact;
        s.started_working = self.started_sessions.working;
        s.started_reports = self.started_sessions.reports;
        s.started_unarchived = self.started_sessions.unarchived;
        let a = &self.appearance;
        s.color_mode = a.theme;
        s.color_theme = a.color_theme.as_deref().unwrap_or("kettu").to_owned();
        s.theme_mix = a.theme_mix.clone().unwrap_or_else(|| json!({}));
        s.trust_in_kettu_look = a.trust_in_kettu_look;
        s.this_computer_name = a.this_computer_name;
        s.custom_host_name.clone_from(&self.custom_host_name);
        s.app_icon_style = a.app_icon;
        s.mac_sync_app_bundle_icon = a.mac_sync_app_bundle_icon;
        s.tray_icon_style = a.tray_icon_style;
        s.tray_icon_color.clone_from(&a.tray_icon_color);
        s.always_on_top = a.always_on_top;
        s.project_sort = a.project_sort;
        s.tray_widgets.clone_from(&a.tray_widgets);
        a.placement.install(s, &a.sidebar_hidden);
        s.activity_sidebar = a.sidebar_style == "activity";
        s.sidebar_activity_time = a.sidebar_activity_time;
        s.flat_sidebar = a.sidebar_arrangement == "flat";
        s.ui_size = a.ui_size.clamp(UI_SIZE_MIN, UI_SIZE_MAX);
        s.text_size = a.text_size.clamp(TEXT_SIZE_MIN, TEXT_SIZE_MAX);
        s.code_size = a.code_size.clamp(CODE_SIZE_MIN, CODE_SIZE_MAX);
        s.code_ligatures = a.code_ligatures;
        s.conversation_width = if a.conversation_width == "wide" { 2 } else { 1 };
        s.wrap_code_blocks = a.code_block_wrap;
        s.expand_long_code_blocks = a.code_block_expand;
        s.zoom_pct = ((a.zoom * 100.).round() as u16).clamp(50, 200);
        s.hover_open_sidebar = a.sidebar_hover;
        s.sidebar_auto_follow = a.sidebar_auto_follow;
        s.collapse_empty_panel = a.close_side_panel_with_last_tab;
        for (i, page) in PAGES.iter().enumerate() {
            s.sidebar_pages[i] = !a.sidebar_hidden.iter().any(|p| p == page);
        }
        s.fonts.clone_from(&a.fonts);
        s.effort_ambient_glow = a.effort_glow;
        s.effort_translated = a.effort_translated;
        s.model_line.clone_from(&a.model_line);
        s.new_session_glow = a.new_session_glow;
        s.power_saving = a.power_saving;
        s.always_reduce_motion = a.reduce_motion == "always";
        s.background_motion = a.background_motion;
        s.effort_style = match a.effort_style.as_str() {
            "vernier" => EffortStyle::Vernier,
            "spectrum" => EffortStyle::Spectrum,
            "harmonic" => EffortStyle::Wave,
            "classic" => EffortStyle::Classic,
            _ => EffortStyle::Dial,
        };
        let th = &self.thread;
        s.restore_cancelled_prompt = th.restore_prompt_on_cancel;
        s.restore_cancelled_attachments = th.restore_attachments_on_cancel;
        s.guided_questions = th.guided_questions;
        s.auto_expand_tools_mode = match th.auto_expand_tools.as_str() {
            "all" => 2,
            "failed" => 1,
            _ => 0,
        };
        s.auto_expand_tools = s.auto_expand_tools_mode == 2;
        s.auto_expand_depth = match th.auto_expand_depth.as_str() {
            "groups" => 0,
            "full" => 2,
            _ => 1,
        };
        s.collapse_after_turn = th.auto_collapse_after_turn;
        s.outline_summaries = th.outline_summaries;
        s.prompt_cache_notices = th.prompt_cache_expiry_notice;
        s.prompt_cache_drop_notice = th.prompt_cache_drop_notice;
        s.auto_hide_floating_board = th.auto_hide_floating_board;
        s.browser_confirm_links = th.confirm_links;
        s.browser = self.browser;
        s.browser_open_links_in = th.open_links_in;
        s.browser_sites = th.always_open_in.clone();
        s.web_link_previews = th.web_link_previews;
        s.auto_translate_thoughts = th.auto_translate_thoughts;
        s.thinking_mode = if th.thought_expand == "expanded" {
            1
        } else {
            2
        };
        let n = &self.notifications;
        s.notify_permission = n.permission;
        s.notify_turn_done = n.turn_ended;
        s.notify_failure = n.error;
        s.notify_routines = n.routines;
        s.notify_sub_sessions = n.sub_sessions;
        s.notify_bot_work = n.bot_work;
        s.notify_updates = n.updates;
        s.notify_plan_limits = n.plan_limits;
        s.notify_plugins = n.plugins;
        s.notify_plugin_kinds.clone_from(&n.plugin_kinds);
        s.notify_sound = n.sound;
        s.notify_sound_always = n.sound_timing == "always";
        s.notify_sounds = n.sounds;
        s.toast_duration = n.toast_duration;
        s.dock_badge = n.badge;
        s.notification_island = n.island;
        s.shortcuts.set_global_toggle(&self.shortcuts.toggle_window);
        s.shortcuts.set_capture_area(&self.shortcuts.capture_area);
        s.shortcuts.set_stop_session(&self.shortcuts.stop_session);
        s.shortcuts
            .set_capture_area_global(self.shortcuts.capture_area_global);
        for (binding, def) in s.shortcuts.bindings.iter_mut().zip(SHORTCUT_DEFS) {
            *binding = self
                .shortcuts
                .overrides
                .get(def.row_id)
                .cloned()
                .unwrap_or_else(|| def.default_combo.to_owned());
        }
        s.git_background_fetch = self.git.background_fetch;
        if let Some(limit) = self.git.auto_fix_max_failures {
            s.autofix_max_failures = limit;
        }
        if let Some(policy) = self.git.new_session_workspace.as_deref() {
            s.new_session_workspace = match policy {
                "worktree" => 1,
                "remember" => 2,
                _ => 0,
            };
        }
        s.terminal_font_size = self.terminal.font_size;
        s.terminal_font_family
            .clone_from(&self.terminal.font_family);
        s.terminal_ctrl_c_copy = self.terminal.ctrl_copy_paste;
        s.release = self.updates.release;
        s.auto_update_extensions = self.updates.auto_update_safe_extensions;
        s.check_agents = self.updates.check_agents;
        s.usage_local_scan = self.usage.from_computer;
        s.usage_sidebar_mode = SIDEBAR
            .iter()
            .position(|name| *name == self.usage.sidebar)
            .unwrap_or(0);
        s.usage_show_left = self.usage.limits == "left";
        s.usage_token_unit = if self.usage.token_unit == "kmb" {
            TokenUnit::Kmb
        } else {
            TokenUnit::Compact
        };
        s.usage_turn_display = match self.usage.turn_display.as_str() {
            "tokens" => TurnUsageDisplay::Tokens,
            "both" => TurnUsageDisplay::Both,
            _ => TurnUsageDisplay::Cost,
        };
        for (i, name) in INDICATORS.iter().enumerate() {
            s.usage_composer_pills[i] = self.usage.indicators.iter().any(|v| v == name);
        }
        s.use_kettu_cloud = self.cloud.enabled;
        s.marketplace_catalog = self.cloud.marketplace_catalog;
        s.remote_desktop.clone_from(&self.remote_desktop);
    }
}

fn capture_general(s: &Settings) -> Value {
    let light_model = match &s.light_model {
        LightModelPref::Small => json!({"mode": "small"}),
        LightModelPref::Session => json!({"mode": "session"}),
        LightModelPref::Pinned { agent_id, model } => {
            json!({"mode": "pinned", "agentId": agent_id, "model": model})
        }
    };
    let thinking_translation_model = match &s.thinking_translation_model {
        ThinkingModelPref::Follow => json!({"mode": "follow"}),
        ThinkingModelPref::Pinned { agent_id, model } => {
            json!({"mode": "pinned", "agentId": agent_id, "model": model})
        }
    };
    json!({
        "language": s.language,
        "defaultAgent": s.default_agent_id,
        "defaultAgentUnset": if s.use_last_agent { "last" } else { "ask" },
        "lastUsedAgent": s.last_used_agent,
        "sendKey": if s.send_with_enter { "enter" } else { "mod-enter" },
        "runningSend": s.running_send(),
        "restoreLastSession": s.restore_last_session,
        "openAtLogin": s.launch_at_login,
        "background": s.keep_in_tray,
        "minimizeOnClose": s.minimize_on_close,
        "trayIcon": s.tray_icon_visible,
        "newSessionList": match s.new_session_list {
            1 => "artifacts",
            2 => "off",
            _ => "sessions",
        },
        "confirmQuitWhileRunning": s.confirm_quit,
        "sessionTitles": s.auto_session_titles,
        "promptSuggestions": s.prompt_suggestions,
        "replyCards": normalize_reply_cards(&s.reply_cards),
        "lightModel": light_model,
        "localizeUpstreamTitles": s.localize_upstream_titles,
        "sessionTitleConstraints": s.session_title_constraints,
        "thinkingTranslationModel": thinking_translation_model,
        "continueAfterLimit": s.plan_limit_fallback,
        "autoSwitchAccountOnLimit": s.auto_switch_account_on_limit,
        "autoArchiveFinishedSessions": s.auto_archive_finished_sessions,
        "autoArchiveFinishedBotWork": s.bot_auto_archive,
        "autoResumeAfterUpdate": s.auto_resume_after_update,
        "strictPermissions": s.strict_command_guard,
        "scratchSessionSubdirs": s.scratch_session_subdirs,
    })
}

fn capture_appearance(s: &Settings) -> Value {
    let hidden = PAGES
        .into_iter()
        .zip(s.sidebar_pages)
        .filter_map(|(name, show)| (!show).then_some(name))
        .collect::<Vec<_>>();
    let effort_style = match s.effort_style {
        EffortStyle::Dial => "morph",
        EffortStyle::Vernier => "vernier",
        EffortStyle::Spectrum => "spectrum",
        EffortStyle::Wave => "harmonic",
        EffortStyle::Classic => "classic",
    };
    let mut map = serde_json::Map::new();
    map.insert("colorTheme".into(), json!(&s.color_theme));
    map.insert("themeMix".into(), s.theme_mix.clone());
    map.insert("theme".into(), json!(s.color_mode));
    map.insert("trustInKettuLook".into(), json!(s.trust_in_kettu_look));
    map.insert(
        "uiSize".into(),
        json!(s.ui_size.clamp(UI_SIZE_MIN, UI_SIZE_MAX)),
    );
    map.insert(
        "textSize".into(),
        json!(s.text_size.clamp(TEXT_SIZE_MIN, TEXT_SIZE_MAX)),
    );
    map.insert(
        "codeSize".into(),
        json!(s.code_size.clamp(CODE_SIZE_MIN, CODE_SIZE_MAX)),
    );
    map.insert("codeLigatures".into(), json!(s.code_ligatures));
    map.insert("appIcon".into(), json!(s.app_icon_style));
    map.insert(
        "macSyncAppBundleIcon".into(),
        json!(s.mac_sync_app_bundle_icon),
    );
    map.insert("thisComputerName".into(), json!(s.this_computer_name));
    map.insert("trayIconStyle".into(), json!(s.tray_icon_style));
    map.insert("trayIconColor".into(), json!(s.tray_icon_color));
    map.insert("alwaysOnTop".into(), json!(s.always_on_top));
    s.plugin_positions.capture(s, &hidden, &mut map);
    map.insert("projectSort".into(), json!(s.project_sort));
    map.insert("trayWidgets".into(), json!(s.tray_widgets));
    map.insert(
        "sidebarStyle".into(),
        json!(if s.activity_sidebar {
            "activity"
        } else {
            "classic"
        }),
    );
    map.insert("sidebarActivityTime".into(), json!(s.sidebar_activity_time));
    map.insert(
        "sidebarArrangement".into(),
        json!(if s.flat_sidebar { "flat" } else { "byHost" }),
    );
    map.insert(
        "conversationWidth".into(),
        json!(if s.conversation_width == 2 {
            "wide"
        } else {
            "standard"
        }),
    );
    map.insert("codeBlockWrap".into(), json!(s.wrap_code_blocks));
    map.insert("codeBlockExpand".into(), json!(s.expand_long_code_blocks));
    map.insert("zoom".into(), json!(f64::from(s.zoom_pct) / 100.));
    map.insert(
        "reduceMotion".into(),
        json!(if s.always_reduce_motion {
            "always"
        } else {
            "system"
        }),
    );
    map.insert("backgroundMotion".into(), json!(s.background_motion));
    map.insert("powerSaving".into(), json!(s.power_saving));
    map.insert("newSessionGlow".into(), json!(s.new_session_glow));
    map.insert("modelLine".into(), json!(s.model_line));
    map.insert("sidebarHover".into(), json!(s.hover_open_sidebar));
    map.insert("sidebarAutoFollow".into(), json!(s.sidebar_auto_follow));
    map.insert(
        "closeSidePanelWithLastTab".into(),
        json!(s.collapse_empty_panel),
    );
    map.insert("fonts".into(), json!(s.fonts));
    map.insert("effortGlow".into(), json!(s.effort_ambient_glow));
    map.insert("effortStyle".into(), json!(effort_style));
    map.insert("effortTranslated".into(), json!(s.effort_translated));
    Value::Object(map)
}

fn capture_thread(s: &Settings) -> Value {
    json!({
        "restorePromptOnCancel": s.restore_cancelled_prompt,
        "restoreAttachmentsOnCancel": s.restore_cancelled_attachments,
        "guidedQuestions": s.guided_questions,
        "autoExpandTools": match s.auto_expand_tools_mode {
            2 => "all",
            1 => "failed",
            _ => if s.auto_expand_tools { "all" } else { "none" },
        },
        "autoExpandDepth": match s.auto_expand_depth {
            0 => "groups",
            2 => "full",
            _ => "details",
        },
        "autoCollapseAfterTurn": s.collapse_after_turn,
        "outlineSummaries": s.outline_summaries,
        "promptCacheExpiryNotice": s.prompt_cache_notices,
        "promptCacheDropNotice": s.prompt_cache_drop_notice,
        "autoHideFloatingBoard": s.auto_hide_floating_board,
        "confirmLinks": s.browser_confirm_links,
        "openLinksIn": s.browser_open_links_in,
        "alwaysOpenIn": s.browser_sites,
        "thoughtExpand": if s.thinking_mode == 1 { "expanded" } else { "collapsed" },
        "autoTranslateThoughts": s.auto_translate_thoughts,
        "webLinkPreviews": s.web_link_previews,
    })
}

fn capture_notifications(s: &Settings) -> Value {
    json!({
        "permission": s.notify_permission,
        "turnEnded": s.notify_turn_done,
        "error": s.notify_failure,
        "routines": s.notify_routines,
        "subSessions": s.notify_sub_sessions,
        "botWork": s.notify_bot_work,
        "updates": s.notify_updates,
        "planLimits": s.notify_plan_limits,
        "plugins": s.notify_plugins,
        "pluginKinds": s.notify_plugin_kinds,
        "sound": s.notify_sound,
        "soundTiming": if s.notify_sound_always { "always" } else { "background" },
        "sounds": s.notify_sounds,
        "toastDuration": s.toast_duration,
        "badge": s.dock_badge,
        "island": s.notification_island,
    })
}

pub(crate) fn capture(s: &Settings) -> Value {
    let indicators = INDICATORS
        .into_iter()
        .zip(s.usage_composer_pills)
        .filter_map(|(name, show)| show.then_some(name))
        .collect::<Vec<_>>();
    let overrides = SHORTCUT_DEFS
        .into_iter()
        .zip(&s.shortcuts.bindings)
        .filter(|(def, key)| def.default_combo != *key)
        .map(|(def, key)| (def.row_id, key))
        .collect::<BTreeMap<_, _>>();
    let idle_sessions = json!({
        "release": match s.idle_release {
            IdleReleaseMode::Auto => "auto",
            IdleReleaseMode::Custom => "custom",
            IdleReleaseMode::Never => "never",
        },
        "outOfView": s.idle_out_of_view,
        "inView": s.idle_in_view,
        "limit": s.idle_limit,
        "compact": s.idle_compact,
    });
    let started_sessions = json!({
        "working": s.started_working,
        "reports": s.started_reports,
        "unarchived": s.started_unarchived,
    });
    let shortcuts = json!({
        "overrides": overrides,
        "toggleWindow": s.shortcuts.global_toggle().unwrap_or_default(),
        "captureArea": s.shortcuts.capture_area().unwrap_or_default(),
        "captureAreaGlobal": s.shortcuts.capture_area_global(),
        "stopSession": s.shortcuts.stop_session(),
    });
    let git = json!({
        "backgroundFetch": s.git_background_fetch,
        "autoFixMaxFailures": s.autofix_max_failures,
        "newSessionWorkspace": match s.new_session_workspace {
            1 => "worktree",
            2 => "remember",
            _ => "local",
        },
    });
    let terminal = json!({
        "fontSize": s.terminal_font_size,
        "fontFamily": s.terminal_font_family,
        "ctrlCopyPaste": s.terminal_ctrl_c_copy,
    });
    let updates = json!({
        "autoUpdateSafeExtensions": s.auto_update_extensions,
        "checkAgents": s.check_agents,
        "automatic": s.release.automatic,
        "source": s.release.source,
        "channel": s.release.channel,
    });
    let usage = json!({
        "fromComputer": s.usage_local_scan,
        "sidebar": SIDEBAR[s.usage_sidebar_mode],
        "limits": if s.usage_show_left { "left" } else { "used" },
        "tokenUnit": if s.usage_token_unit == TokenUnit::Kmb { "kmb" } else { "locale" },
        "turnDisplay": match s.usage_turn_display {
            TurnUsageDisplay::Cost => "cost",
            TurnUsageDisplay::Tokens => "tokens",
            TurnUsageDisplay::Both => "both",
        },
        "indicators": indicators,
    });
    let cloud = json!({
        "enabled": s.use_kettu_cloud,
        "marketplaceCatalog": s.marketplace_catalog,
    });
    let mut root = serde_json::Map::new();
    root.insert("general".into(), capture_general(s));
    root.insert("idleSessions".into(), idle_sessions);
    root.insert("bots".into(), json!(s.bot_policy));
    root.insert("workflow".into(), json!(s.workflow));
    root.insert("startedSessions".into(), started_sessions);
    root.insert("appearance".into(), capture_appearance(s));
    root.insert("browser".into(), json!(s.browser));
    root.insert("thread".into(), capture_thread(s));
    root.insert("notifications".into(), capture_notifications(s));
    root.insert("shortcuts".into(), shortcuts);
    root.insert("git".into(), git);
    root.insert("terminal".into(), terminal);
    root.insert("updates".into(), updates);
    root.insert("usage".into(), usage);
    root.insert("cloud".into(), cloud);
    root.insert("remoteDesktop".into(), json!(s.remote_desktop));
    updates::capture_agent_settings(s, &mut root);
    Value::Object(root)
}

// Send only fields the user changed. In particular, command-line appearance
// overrides and platform font fallbacks must not overwrite saved preferences.
pub(super) fn delta(previous: &Value, current: &Value) -> Option<Value> {
    let mut diff = serde_json::Map::new();
    for (section, fields) in current.as_object()? {
        let mut changes = serde_json::Map::new();
        for (key, value) in fields.as_object()? {
            if previous[section][key] == *value {
                continue;
            }
            // Each sound has its own host merge key. A concurrent edit on a
            // different scenario must survive this patch.
            let change = if section == "notifications" && key == "sounds" {
                Value::Object(
                    value
                        .as_object()?
                        .iter()
                        .filter(|(name, tone)| previous[section][key][*name] != **tone)
                        .map(|(name, tone)| (name.clone(), tone.clone()))
                        .collect(),
                )
            } else {
                value.clone()
            };
            changes.insert(key.clone(), change);
        }
        // The host validates both sides together, including reorders within one side.
        if section == "appearance"
            && (changes.contains_key("toolbarLeft") || changes.contains_key("toolbarRight"))
        {
            for side in ["toolbarLeft", "toolbarRight"] {
                changes.insert(side.into(), fields[side].clone());
            }
        }
        if !changes.is_empty() {
            diff.insert(section.clone(), Value::Object(changes));
        }
    }
    (!diff.is_empty()).then_some(Value::Object(diff))
}

pub(super) struct Pending {
    pub(super) token: u32,
    pub(super) sent: Option<Value>,
    pub(super) patch: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LogStatus {
    pub(crate) agent_id: String,
    pub(crate) rows: u64,
    pub(crate) failed: bool,
    pub(crate) found: Option<bool>,
    pub(crate) first: Option<i64>,
    pub(crate) synced_at: Option<i64>,
    pub(crate) shared_with: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct ScanProgress {
    pub(crate) bytes: u64,
    pub(crate) done: u64,
}

#[derive(Deserialize)]
pub(crate) struct Today {
    total: u64,
    cost: Option<f64>,
    unpriced: u64,
    pub(crate) scanning: bool,
    pub(crate) progress: Option<ScanProgress>,
    pub(crate) recorded: bool,
    pub(crate) logs: Vec<LogStatus>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveSettingsChoice {
    pub(crate) id: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) full_access: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveSettingsLimit {
    pub(crate) window: String,
    pub(crate) label: String,
    pub(crate) used_percent: Option<f64>,
    pub(crate) level: String,
    pub(crate) resets_at: Option<i64>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveSettingsAgent {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) proxy: Option<system::network::Proxy>,
    pub(crate) name: String,
    pub(crate) harness_id: String,
    pub(crate) harness_name: String,
    pub(crate) is_default: bool,
    pub(crate) disabled: bool,
    pub(crate) color: Option<String>,
    pub(crate) state: String,
    pub(crate) detail: Option<String>,
    pub(crate) version: Option<String>,
    pub(crate) account_kind: String,
    pub(crate) account_email: Option<String>,
    pub(crate) account_label: Option<String>,
    pub(crate) account_tier: Option<String>,
    pub(crate) reports_limits: bool,
    pub(crate) limits_reason: Option<String>,
    pub(crate) limits_error: Option<String>,
    pub(crate) observed_at: Option<i64>,
    pub(crate) primary_limit: Option<LiveSettingsLimit>,
    #[serde(default)]
    pub(crate) limits: Vec<LiveSettingsLimit>,
    #[serde(default)]
    pub(crate) exhausted_secondary: Vec<String>,
    pub(crate) api_key_set: Option<bool>,
    pub(crate) can_logout: bool,
    pub(crate) signed_in: bool,
    #[serde(default)]
    pub(crate) shares_sign_in: bool,
    #[serde(default)]
    pub(crate) sign_in_methods: Vec<AgentSignInMethod>,
    pub(crate) google_sign_in: Option<GoogleSignIn>,
    pub(crate) isolation_mode: Option<String>,
    pub(crate) isolation_shared_config: Option<bool>,
    pub(crate) takes_start_mode: bool,
    #[serde(default)]
    pub(crate) takes_optional_permission_modes: bool,
    pub(crate) start_mode: Option<String>,
    #[serde(default)]
    pub(crate) modes: Vec<LiveSettingsChoice>,
    #[serde(default)]
    pub(crate) models: Vec<LiveSettingsChoice>,
    #[serde(default)]
    pub(crate) role_efforts: HashMap<String, Vec<LiveSettingsChoice>>,
    #[serde(default)]
    pub(crate) pinned_models: Vec<String>,
    #[serde(default)]
    pub(crate) takes_auto_compact: bool,
    #[serde(default)]
    pub(crate) update_available: bool,
    pub(crate) update_version: Option<String>,
    #[serde(default)]
    pub(crate) update_skipped: bool,
    pub(crate) update_checked_at: Option<i64>,
    pub(crate) cli_command: Option<String>,
    pub(crate) cli_found: Option<bool>,
    pub(crate) cli_version: Option<String>,
    pub(crate) cli_problem: Option<String>,
    pub(crate) cli_minimum_version: Option<String>,
    #[serde(default)]
    pub(crate) cli_checkable: bool,
    #[serde(default)]
    pub(crate) can_install: bool,
    #[serde(default)]
    pub(crate) can_update: bool,
    pub(crate) managed_update_version: Option<String>,
    #[serde(default)]
    pub(crate) update_downgrade: bool,
    pub(crate) task_kind: Option<String>,
    pub(crate) task_state: Option<String>,
    pub(crate) task_method: Option<String>,
    #[serde(default)]
    pub(crate) task_has_error: bool,
    #[serde(default)]
    pub(crate) can_be_light_task: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveAddableHarness {
    pub(crate) harness_id: String,
    pub(crate) harness_name: String,
    pub(crate) version: Option<String>,
    pub(crate) can_use_default: bool,
    pub(crate) multi_agent: bool,
    pub(crate) isolation_minimum: Option<String>,
    #[serde(default)]
    pub(crate) takes_key: bool,
    #[serde(default)]
    pub(crate) providers: bool,
    #[serde(default)]
    pub(crate) native_sources: bool,
    pub(crate) command: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveIdleReleaseRule {
    pub(crate) now: bool,
    pub(crate) out_of_view: u16,
    pub(crate) in_view: u16,
    pub(crate) limit: Option<u8>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveIdleReleaseState {
    pub(crate) memory: String,
    pub(crate) rule: Option<LiveIdleReleaseRule>,
    #[serde(default)]
    pub(crate) fallback: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveAgentsOverview {
    #[serde(default)]
    pub(crate) harnesses: Vec<crate::settings::harnesses::Harness>,
    pub(crate) agents: Vec<LiveSettingsAgent>,
    #[serde(default)]
    pub(crate) addable: Vec<LiveAddableHarness>,
    pub(crate) idle_release: Option<LiveIdleReleaseState>,
    #[serde(default)]
    pub(crate) environment: Option<LiveEnvironmentInfo>,
    #[serde(default)]
    pub(crate) pi_permission_modes: bool,
    #[serde(default = "default_max_pinned_models")]
    pub(crate) max_pinned_models: usize,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveAgentConfigPlace {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) exists: bool,
    pub(crate) env_var: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveAgentDetails {
    pub(crate) agent_id: String,
    #[serde(default)]
    pub(crate) config: Vec<LiveAgentConfigPlace>,
}

#[derive(Default)]
pub(crate) struct State {
    startup: bool,
    pub(super) last_session: Option<String>,
    remembering: Option<(u32, Option<String>)>,
    last_project: Option<String>,
    desired_project: Option<Option<String>>,
    remembering_project: Option<(u32, Option<String>)>,
    close_prompt: bool,
    desktop: desktop::State,
    pub(crate) removing_link_site: Option<String>,
    pub(crate) site_visit_requests: crate::links::VisitRequests,
    pub(crate) browser_connection: browser::State,
    pub(crate) hotkeys: hotkeys::State,
    pub(crate) plugin_notice_support: bool,
    startup_language: Option<bool>,
    welcome_language: Option<LanguagePref>,
    startup_dark: Option<bool>,
    pub(super) baseline: Option<Value>,
    pub(super) server_baseline: Option<Value>,
    pub(super) confirmed_revision: Option<u64>,
    pub(super) pending: Option<Pending>,
    pub(crate) failed: bool,
    pub(crate) today: Option<Today>,
    pub(crate) today_failed: bool,
    pub(crate) maintenance: Option<u32>,
    today_token: Option<u32>,
    refresh_again: bool,
    pub(crate) agents_overview: Option<LiveAgentsOverview>,
    pub(crate) workflow_choices: crate::settings::workflows::Service,
    pub(crate) agents_overview_failed: bool,
    pub(crate) agents_overview_token: Option<u32>,
    agents_refresh_again: bool,
    pub(crate) agents_action_token: Option<u32>,
    agents_action_kind: Option<&'static str>,
    pub(crate) agent_details: HashMap<String, Vec<LiveAgentConfigPlace>>,
    agent_details_token: Option<u32>,
    pub(crate) agents_extra: LiveAgentsExtra,
    pub(crate) onboarding: LiveOnboardingState,
    pub(super) split: LiveSplitState,
    board_view: LiveBoardViewState,
    terminal_dock: LiveTerminalDockState,
    pub(crate) developer: developer::State,
    computer: computer::State,
    pub(crate) preferences: preferences::State,
    pub(crate) publishing: publishing::State,
    pub(crate) system: system::State,
}

impl State {
    pub(crate) fn launch_language(&self) -> Option<bool> {
        self.startup_language
    }

    pub(crate) fn select_welcome_language(&mut self, language: LanguagePref) {
        self.startup_language = None;
        self.welcome_language = Some(language);
    }

    pub(crate) fn select_language(&mut self, language: LanguagePref) {
        // Re-selecting the visible CLI override is an explicit edit too.
        // Otherwise a matching launch flag would prevent the preference
        // from ever reaching the persisted profile.
        // Keep the effective startup language until its write succeeds so
        // a failed patch restores the same locale on both sides of the pipe.
        if self.startup_language.is_some()
            && let (Some(baseline), Some(saved)) = (&mut self.baseline, &self.server_baseline)
            && baseline["general"]["language"] == json!(language)
        {
            if saved["general"]["language"] == json!(language) {
                self.startup_language = None;
            } else {
                baseline["general"]["language"] = saved["general"]["language"].clone();
            }
        }
    }

    fn apply_startup(&mut self, s: &mut Settings) {
        // CLI flags apply to this launch. An explicit choice on the welcome
        // screen is an edit, including a choice to follow the system again.
        if let Some(zh) = self.startup_language
            && self.welcome_language.is_none()
        {
            s.language = if zh {
                LanguagePref::Chinese
            } else {
                LanguagePref::English
            };
        }
        if let Some(dark) = self.startup_dark.take() {
            s.color_mode = if dark {
                ColorMode::Dark
            } else {
                ColorMode::Light
            };
        }
        self.baseline = Some(capture(s));
        if let Some(language) = self.welcome_language.take() {
            s.language = language;
        }
    }

    pub(crate) fn new(options: &Options) -> Self {
        Self {
            startup: true,
            desktop: desktop::State::new(options.opened_at_login),
            startup_language: options.zh,
            startup_dark: options.dark,
            onboarding: LiveOnboardingState::new(options.scene == crate::Scene::Live),
            ..Self::default()
        }
    }

    pub(crate) fn skip_session_restore(&mut self) {
        // Choosing a folder takes precedence even if its acknowledgement
        // arrives after the saved settings.
        self.startup = false;
    }

    pub(crate) fn disconnected(&mut self) {
        self.hotkeys.clear_plugins();
        self.plugin_notice_support = false;
        self.remembering = None;
        self.remembering_project = None;
        self.baseline = None;
        self.server_baseline = None;
        self.confirmed_revision = None;
        self.pending = None;
        self.removing_link_site = None;
        self.site_visit_requests = Default::default();
        self.browser_connection = Default::default();
        self.desktop.disconnected();
        self.failed = true;
        self.today = None;
        self.today_token = None;
        self.refresh_again = false;
        self.maintenance = None;
        self.agents_overview = None;
        self.workflow_choices = Default::default();
        self.agents_overview_failed = false;
        self.agents_overview_token = None;
        self.agents_refresh_again = false;
        self.agents_action_token = None;
        self.agents_action_kind = None;
        self.agent_details.clear();
        self.agent_details_token = None;
        self.agents_extra.clear();
        self.onboarding.disconnected();
        self.split.disconnected();
        self.board_view.disconnected();
        self.terminal_dock.disconnected();
        self.developer = developer::State::default();
        self.computer = computer::State::default();
        self.preferences = preferences::State::default();
        self.publishing = publishing::State::default();
        self.system = system::State::default();
    }

    pub(crate) fn active_agent_action(&self) -> Option<&'static str> {
        self.agents_action_kind
    }

    pub(crate) fn effective_project(&self) -> Option<&str> {
        self.desired_project
            .as_ref()
            .unwrap_or(&self.last_project)
            .as_deref()
    }

    pub(crate) fn loaded(&self) -> bool {
        self.baseline.is_some()
    }
}

fn session_key_if_eligible(available: bool, has_error: bool, key: Option<&str>) -> Option<&str> {
    if available && !has_error { key } else { None }
}

pub(super) fn available_session_key(session: &crate::Session) -> Option<&str> {
    session_key_if_eligible(
        session.session_available(),
        session.live.error.is_some(),
        session.live.session_key(),
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct LaunchContext {
    first_startup: bool,
    host_ready: bool,
    on_chat_page: bool,
    no_overlay: bool,
    no_pane: bool,
    no_onboarding: bool,
    not_split: bool,
    on_initial_draft: bool,
    no_project: bool,
    no_desired_project: bool,
    has_pending_input: bool,
}

impl LaunchContext {
    fn untouched_draft(self) -> bool {
        self.first_startup
            && self.host_ready
            && self.on_chat_page
            && self.no_overlay
            && self.no_pane
            && self.no_onboarding
            && self.not_split
            && self.on_initial_draft
            && self.no_project
            && self.no_desired_project
    }

    fn can_displace_draft(self) -> bool {
        self.untouched_draft() && !self.has_pending_input
    }
}

impl Workbench {
    pub(crate) fn default_draft_project(&self) -> Option<String> {
        if let Some(live) = &self.live {
            let path = self.live_settings.effective_project()?;
            return live
                .projects
                .iter()
                .find(|p| !p.missing && p.path == path)
                .map(|p| p.path.clone());
        }
        self.composer.remembered_project()
    }

    pub(crate) fn remember_live_project(
        &mut self,
        project: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let project = project.filter(|p| !p.trim().is_empty());
        if self.live.is_none() {
            self.composer.set_remembered_project(project);
            return;
        }
        self.live_settings.desired_project = Some(project);
        self.flush_live_project(cx);
    }

    fn flush_live_project(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.live_settings;
        if !state.loaded() || state.pending.is_some() || state.remembering_project.is_some() {
            return;
        }
        let Some(target) = state.desired_project.clone() else {
            return;
        };
        if target == state.last_project {
            state.desired_project = None;
            return;
        }
        if let Some(path) = target.as_deref()
            && !self
                .live
                .as_ref()
                .is_some_and(|live| live.projects.iter().any(|p| !p.missing && p.path == path))
        {
            return;
        }
        let data = json!({"action":"rememberProject", "project":target});
        if let Some(token) = self.send_service("settings", self.active, data, cx) {
            self.live_settings.remembering_project = Some((token, target));
        }
    }

    pub(crate) fn remember_live_selection(&mut self, cx: &mut Context<Self>) {
        self.remember_live_split(cx);
        let state = &self.live_settings;
        if !state.loaded()
            || state.pending.is_some()
            || state.remembering.is_some()
            || !self.settings.restore_last_session
            || self.page != Page::Chat
        {
            return;
        }
        let key = available_session_key(&self.sessions[self.active]);
        if state.last_session.as_deref() == key {
            return;
        }
        let key = key.map(str::to_owned);
        let data = json!({"action":"remember", "session":key});
        if let Some(token) = self.send_service("settings", self.active, data, cx) {
            self.live_settings.remembering = Some((token, key));
        }
    }

    fn restore_live_selection(
        &mut self,
        saved: &Snapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.live_settings.last_session = saved.last_session.clone();
        self.live_settings.last_project = saved.last_project.clone();
        self.live_settings.split.last_split = if self.settings.restore_last_session {
            saved.last_split.as_ref().and_then(split::parse_saved_split)
        } else {
            None
        };
        // A reconnect or a slow first catalog must not displace the user's work.
        let first = std::mem::take(&mut self.live_settings.startup);
        if first && !self.is_remote_workspace() {
            self.sync_active_workspace_filter(saved.host_filter.clone(), cx);
        }
        let active = &self.sessions[self.active];
        let launch = LaunchContext {
            first_startup: first,
            host_ready: self.host.as_ref().is_some_and(|h| h.ready),
            on_chat_page: self.page == Page::Chat,
            no_overlay: self.overlay.is_none(),
            no_pane: self.pane.is_none(),
            no_onboarding: self.onboarding.is_none(),
            not_split: !self.split.is_split(),
            on_initial_draft: self.active == 0 && active.is_draft(),
            no_project: active.project.is_empty()
                && active.live.agent_id.is_empty()
                && active.live.preview.is_none(),
            no_desired_project: self.live_settings.desired_project.is_none(),
            has_pending_input: self.composer.has_pending_input(cx),
        };
        let untouched_draft = launch.untouched_draft();
        let can_displace = launch.can_displace_draft();
        if can_displace && self.settings.restore_last_session {
            if self.try_restore_live_split(window, cx) {
                self.flush_live_project(cx);
                return false;
            }
            if let Some(key) = saved.last_session.as_deref()
                && let Some(index) = self
                    .sessions
                    .iter()
                    .position(|s| available_session_key(s) == Some(key))
            {
                self.open_session(index, window, cx);
                self.flush_live_project(cx);
                return false;
            }
        }
        if untouched_draft && let Some(project) = self.default_draft_project() {
            self.sessions[self.active].project = project;
            cx.notify();
        }
        self.remember_live_selection(cx);
        self.flush_live_project(cx);
        can_displace
    }

    pub(crate) fn today_label(&self) -> Option<String> {
        let today = self.live_settings.today.as_ref()?;
        match self.settings.usage_sidebar_mode {
            0 => Some(crate::composer::format_live_tokens(
                today.total,
                self.theme.zh,
                self.settings.usage_token_unit,
            )),
            1 => today
                .cost
                .map(|cost| format!("${cost:.2}{}", if today.unpriced > 0 { "+" } else { "" })),
            2 => self.sessions[self.active]
                .host_info
                .plan
                .as_ref()
                .and_then(|plan| {
                    plan.limits
                        .iter()
                        .filter_map(|v| v.used_percent)
                        .max_by(f64::total_cmp)
                        .map(|used| {
                            format!(
                                "{:.0}%",
                                if self.settings.usage_show_left {
                                    100. - used
                                } else {
                                    used
                                }
                            )
                        })
                }),
            _ => None,
        }
    }

    pub(crate) fn refresh_today(&mut self, cx: &mut Context<Self>) {
        if self.live_settings.today_token.is_some() {
            self.live_settings.refresh_again = true;
            return;
        }
        self.live_settings.today_token =
            self.send_service("settings", self.active, json!({"action":"today"}), cx);
        self.live_settings.today_failed = self.live_settings.today_token.is_none();
    }

    pub(crate) fn refresh_live_agents_overview(&mut self, cx: &mut Context<Self>) {
        if self.live_settings.agents_overview_token.is_some() {
            self.live_settings.agents_refresh_again = true;
            return;
        }
        self.live_settings.agents_overview_token = self.send_service(
            "settings",
            self.active,
            json!({"action": "agentsOverview"}),
            cx,
        );
        self.live_settings.agents_overview_failed =
            self.live_settings.agents_overview_token.is_none();
        cx.notify();
    }

    pub(crate) fn load_live_agent_details(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        self.live_settings.agent_details_token = self.send_service(
            "settings",
            self.active,
            json!({"action": "agentDetails", "agentId": agent_id}),
            cx,
        );
    }

    pub(crate) fn run_live_agent_action(
        &mut self,
        kind: &'static str,
        payload: Value,
        cx: &mut Context<Self>,
    ) {
        if self.live_settings.agents_action_token.is_some() {
            return;
        }
        if let Some(token) = self.send_service("settings", self.active, payload, cx) {
            self.live_settings.agents_action_token = Some(token);
            self.live_settings.agents_action_kind = Some(kind);
            cx.notify();
        } else {
            self.notice(
                self.theme
                    .tr("Local service request failed.", "本机服务请求失败。"),
                cx,
            );
        }
    }

    pub(crate) fn load_live_settings(&mut self, cx: &mut Context<Self>) {
        if self.live_settings.pending.is_some() {
            return;
        }
        if let Some(token) = self.send_service("settings", self.active, json!({"action":"get"}), cx)
        {
            self.live_settings.failed = false;
            self.live_settings.pending = Some(Pending {
                token,
                sent: None,
                patch: None,
            });
        } else {
            self.live_settings.failed = true;
        }
    }

    pub(crate) fn set_live_cloud(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if !self.live_settings.loaded() || !self.services_ready() {
            return;
        }
        let prev_cloud = self.settings.use_kettu_cloud;
        self.settings.use_kettu_cloud = enabled;
        if !enabled || prev_cloud != enabled {
            self.invalidate_live_sync(None, cx);
        }
        self.sync_live_settings(cx);
        cx.notify();
    }

    pub(crate) fn sync_live_settings(&mut self, cx: &mut Context<Self>) {
        if self.live_settings.pending.is_some() {
            return;
        }
        let Some(previous) = &self.live_settings.baseline else {
            return;
        };
        let sent = capture(&self.settings);
        let Some(patch) = delta(previous, &sent) else {
            return;
        };
        let data = json!({"action":"patch","patch":&patch});
        if let Some(token) = self.send_service("settings", self.active, data, cx) {
            self.live_settings.pending = Some(Pending {
                token,
                sent: Some(sent),
                patch: Some(patch),
            });
        } else {
            self.live_settings.disconnected();
            self.disconnect_native_themes();
        }
    }

    fn sync_ui_from_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_project_sort_preference(self.settings.project_sort, cx);
        let s = &mut self.settings;
        let system = Theme::system(cx);
        self.theme.dark = match s.color_mode {
            ColorMode::Light => false,
            ColorMode::Dark => true,
            ColorMode::System => system.dark,
        };
        self.theme.dark = s.theme_dark(self.theme.dark);
        s.sync_theme_mode(self.theme.dark);
        self.theme.zh = s.language.is_zh(system.zh);
        self.theme.reduce_motion = s.reduce_motion();
        s.last_theme_dark = Some(self.theme.dark);
        s.last_theme_zh = Some(self.theme.zh);
        s.sync_typography_to_theme(&mut self.theme);
        self.apply_window_appearance(window, cx);
        if let Some(inp) = self.settings.title_rule_input.clone() {
            let val = self.settings.session_title_constraints.clone();
            inp.update(cx, |state, cx| {
                if state.value().as_str() != val {
                    state.set_value(val, window, cx);
                }
            });
        }
        self.composer
            .set_submit_on_enter(self.settings.send_with_enter, cx);
        let left = self.settings.usage_show_left;
        self.set_limit_display(left);
        if let Some(ob) = self.onboarding.as_mut()
            && ob.is_live_first_run()
        {
            ob.sync_language(self.settings.language);
        }
        self.apply_theme(window, cx);
        if !self.native_host()
            || self.settings.color_theme != "kettu"
            || self
                .settings
                .theme_mix
                .as_object()
                .is_none_or(|mix| !mix.is_empty())
        {
            self.sync_native_theme(cx);
        }
    }

    fn install_preferences(
        &mut self,
        saved: &Snapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prev_cloud = self.settings.use_kettu_cloud;
        let prev_guided = self.settings.guided_questions;
        let s = &mut self.settings;
        saved.install(s);
        if !s.workflow.enabled {
            self.composer.disable_workflows();
        }
        self.live_settings.apply_startup(s);
        if prev_guided != self.settings.guided_questions {
            self.refresh_question_steps();
        }
        if prev_cloud != self.settings.use_kettu_cloud {
            self.invalidate_live_sync(Some(window), cx);
        }
        self.sync_ui_from_settings(window, cx);
    }

    pub(crate) fn receive_settings(
        &mut self,
        _id: usize,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.receive_host_filter(token, &result, cx)
            || self.receive_host_workspaces(token, &result, window, cx)
        {
            return;
        }
        if self.pending_theme_response(token) {
            self.receive_native_theme(token, result, window, cx);
            return;
        }
        if self.live_settings.workflow_choices.receive(token, &result) {
            cx.notify();
            return;
        }
        if self.receive_browser_connection(token, &result, cx) {
            return;
        }
        if token == 0 && self.receive_desktop_update(token, &result, window, cx) {
            return;
        }
        if self.receive_site_visits(token, &result, cx) {
            return;
        }
        if self.receive_star(token, &result, cx) {
            return;
        }
        if self.receive_publishing(token, &result, window, cx) {
            return;
        }
        if self.receive_desktop_preferences(token, &result, window, cx) {
            return;
        }
        if self.receive_computer_status(token, &result, cx) {
            return;
        }
        if token == 0
            && let Ok(message) = &result
            && message["event"] == "diagnostics"
        {
            self.diagnostics_changed(message["autoReport"] == true, window, cx);
            return;
        }
        if token == 0 {
            if let Ok(data) = result
                && self.live_settings.loaded()
            {
                if matches!(
                    data["event"].as_str(),
                    Some("attention" | "badge" | "sound" | "update" | "plugin")
                ) {
                    self.handle_host_notification(data, window, cx);
                } else if data["event"] == "usage" {
                    self.refresh_today(cx);
                } else if data["event"] == "gitTools" {
                    self.live_settings.developer.update_tools(&data);
                } else if data["event"] == "themes" {
                    self.live_settings.system.extensions.invalidate();
                    self.refresh_native_themes(cx);
                } else if data["event"] == "agents" {
                    self.refresh_live_agents_overview(cx);
                } else if data["event"] == "updated" {
                    let ext_onboarding = onboarding::external_onboarding_update(
                        self.live_settings.confirmed_revision,
                        &data,
                    );
                    let ext_board_view = board_view::external_board_view_update(
                        self.live_settings.confirmed_revision,
                        &data,
                    );
                    let ext_terminal_dock = terminal_dock::external_terminal_dock_update(
                        self.live_settings.confirmed_revision,
                        &data,
                    );
                    let ext_idle_archive =
                        external_idle_archive_update(self.live_settings.confirmed_revision, &data);
                    let prev_cloud = self.settings.use_kettu_cloud;
                    let prev_guided = self.settings.guided_questions;
                    if updates::apply_external_update(
                        &mut self.live_settings,
                        &mut self.settings,
                        &data,
                    ) {
                        if data["marketplaceChanged"] == true {
                            self.refresh_installed_items(cx);
                            self.refresh_native_themes(cx);
                            if self.live_market.overview.is_some() {
                                self.request_live_market_overview(cx);
                            }
                        }
                        if prev_cloud != self.settings.use_kettu_cloud {
                            self.invalidate_live_sync(Some(window), cx);
                        }
                        if prev_guided != self.settings.guided_questions {
                            self.refresh_question_steps();
                        }
                        self.sync_ui_from_settings(window, cx);
                        if self.page == Page::Usage && self.live_usage.dirty {
                            self.ensure_live_usage_loaded(cx);
                        }
                    }
                    if let Some((view, rev)) = ext_board_view {
                        self.handle_external_board_view_update(view, rev, cx);
                    }
                    if let Some((dock, rev)) = ext_terminal_dock {
                        self.handle_external_terminal_dock_update(dock, rev, cx);
                    }
                    if let Some(wire) = ext_onboarding {
                        self.handle_external_onboarding_update(wire, window, cx);
                    }
                    if let Some((days, confirmed)) = ext_idle_archive {
                        self.sync_idle_archive_from_settings(days, confirmed);
                    }
                    self.refresh_custom_draft_models();
                    self.ensure_draft_options(cx);
                    self.check_initial_agent(cx);
                }
            }
            return;
        }
        if let Some((_, key)) = self
            .live_settings
            .remembering
            .take_if(|(id, _)| *id == token)
        {
            if result.is_ok_and(|data| data["remembered"] == true) {
                self.live_settings.last_session = key;
                self.remember_live_selection(cx);
            } else {
                self.notice(
                    self.theme.tr(
                        "Could not save the last session.",
                        "无法保存上次打开的会话。",
                    ),
                    cx,
                );
            }
            return;
        }
        if let Some((_, project)) = self
            .live_settings
            .remembering_project
            .take_if(|(id, _)| *id == token)
        {
            if result.is_ok_and(|data| data["remembered"] == true) {
                self.live_settings.last_project = project;
                if self.live_settings.desired_project.as_ref()
                    == Some(&self.live_settings.last_project)
                {
                    self.live_settings.desired_project = None;
                }
                self.flush_live_project(cx);
            } else {
                self.live_settings.desired_project = None;
                self.notice(
                    self.theme.tr(
                        "Could not save the last selected project.",
                        "无法保存上次选择的项目。",
                    ),
                    cx,
                );
            }
            return;
        }
        if self.handle_remember_split_response(token, &result, cx) {
            return;
        }
        if self.handle_remember_board_view_response(token, &result, cx) {
            return;
        }
        if self.handle_remember_terminal_dock_response(token, &result, cx) {
            return;
        }
        if self.receive_developer_service(token, &result, cx) {
            return;
        }
        if self.receive_system_settings(token, &result, window, cx) {
            return;
        }
        if self.live_settings.today_token == Some(token) {
            self.live_settings.today_token = None;
            self.live_settings.today = result.ok().and_then(|v| serde_json::from_value(v).ok());
            self.live_settings.today_failed = self.live_settings.today.is_none();
            if std::mem::take(&mut self.live_settings.refresh_again) {
                self.refresh_today(cx);
            }
            return;
        }
        if self.live_settings.maintenance == Some(token) {
            self.live_settings.maintenance = None;
            let t = self.theme;
            let message = match result {
                Ok(data) if data["cleared"] == true => {
                    t.tr("Usage record cleared.", "已清除用量记录。")
                }
                Ok(data) if data["synced"] == true => {
                    t.tr("Usage sync requested.", "已请求同步用量。")
                }
                Ok(data) if data["reimported"] == true => {
                    t.tr("Logs re-imported.", "已重新导入日志。")
                }
                _ => t.tr("Usage operation failed.", "用量操作失败。"),
            };
            self.notice(message, cx);
            self.refresh_today(cx);
            return;
        }
        if self.live_settings.agents_overview_token == Some(token) {
            self.live_settings.agents_overview_token = None;
            let parsed = result
                .ok()
                .and_then(|v| serde_json::from_value::<LiveAgentsOverview>(v).ok());
            if let Some(overview) = parsed {
                self.settings.pi_permission_modes = overview.pi_permission_modes;
                self.live_settings.agents_overview = Some(overview);
                self.live_settings.agents_overview_failed = false;
            } else {
                self.live_settings.agents_overview_failed = true;
            }
            if std::mem::take(&mut self.live_settings.agents_refresh_again) {
                self.refresh_live_agents_overview(cx);
            }
            cx.notify();
            return;
        }
        if self.live_settings.agent_details_token == Some(token) {
            self.live_settings.agent_details_token = None;
            if let Ok(v) = result
                && let Ok(details) = serde_json::from_value::<LiveAgentDetails>(v)
            {
                self.live_settings
                    .agent_details
                    .insert(details.agent_id, details.config);
                cx.notify();
            }
            return;
        }
        if self.receive_add_sources(token, &result, cx)
            || self.receive_agent_folder(token, &result, cx)
            || self.receive_google_login(token, &result, window, cx)
            || self.handle_agents_extra_response(token, &result, cx)
            || self.handle_task_confirm_response(token, &result, cx)
            || self.handle_task_lifecycle_response(token, &result, cx)
        {
            return;
        }
        if self.live_settings.agents_action_token == Some(token) {
            self.live_settings.agents_action_token = None;
            let kind = self.live_settings.agents_action_kind.take();
            let target = self.live_settings.agents_extra.action_target.take();
            if kind == Some("copySignIn") {
                let label = if result.is_ok() {
                    "agents.signInCopied"
                } else {
                    "agents.signInCopyFailed"
                };
                self.notice(self.theme.setting(label), cx);
                return;
            }
            if let Some(task_kind @ ("skipUpdate" | "unskipUpdate")) = kind {
                self.handle_agent_task_action_result(task_kind, target, result, cx);
                return;
            }
            match result {
                Ok(data) => {
                    if kind == Some("add") {
                        if let Some(overview_val) = data.get("overview").cloned()
                            && let Ok(overview) =
                                serde_json::from_value::<LiveAgentsOverview>(overview_val)
                        {
                            self.live_settings.agents_overview = Some(overview);
                            self.live_settings.agents_overview_failed = false;
                        }
                        if let Some(issue) = data.get("issue").and_then(Value::as_str) {
                            let message = match issue {
                                "site" => self.theme.tr("Agent added. Choose its Codebuddy site before entering the key.", "智能体已添加。请先选择 Codebuddy 站点，再输入密钥。"),
                                "key" => self.theme.tr("Agent added. Set its API key on the account page.", "智能体已添加。请在账户设置中重新设置 API 密钥。"),
                                "bridge" => self.theme.tr("Agent added. The protocol bridge could not be installed.", "智能体已添加。协议转换桥安装失败。"),
                                "sources" => self.theme.tr("Agent added. Check its model sources and try again.", "智能体已添加。请检查模型来源并重试。"),
                                _ => self.theme.tr("Agent added, but the agent list could not be refreshed.", "智能体已添加，但刷新智能体列表失败。"),
                            };
                            self.notice(message, cx);
                            if data.get("overview").is_none_or(Value::is_null) {
                                self.refresh_live_agents_overview(cx);
                            }
                        }
                        let active = self.settings.agent_dialog.is_some();
                        self.close_add_agent(window, cx);
                        if !active {
                            return;
                        }
                        if let Some(id) = data.get("agentId").and_then(Value::as_str) {
                            self.settings.subpage =
                                Some(crate::settings::SubPage::AgentDetail(id.to_owned()));
                            self.settings.scroll_epoch += 1;
                            self.load_live_agent_details(id, cx);
                            self.load_live_agent_auto_compact(id, cx);
                            if data.get("login").and_then(Value::as_bool) == Some(true) {
                                self.open_google_login(id, window, cx);
                            }
                        }
                    } else if let Ok(overview) = serde_json::from_value::<LiveAgentsOverview>(data)
                    {
                        if kind == Some("agentKey") {
                            self.close_agent_key(window, cx);
                            if let Some(id) = target.as_deref() {
                                self.load_live_agent_details(id, cx);
                            }
                        }
                        if kind == Some("agentProxy") {
                            self.accept_agent_proxy(target.as_deref());
                        }
                        if kind == Some("checkUpdates") {
                            self.live_settings.agents_extra.last_updates_note =
                                Some(summarize_update_check(&overview, self.theme));
                            self.live_settings.agents_extra.last_env_error = None;
                        } else if matches!(kind, Some("check" | "checkOne" | "reloadEnv")) {
                            self.live_settings.agents_extra.last_env_error = None;
                        } else if kind == Some("setPinned") {
                            self.live_settings.agents_extra.pinned_unsupported = false;
                            if let Some(id) = target.as_deref() {
                                self.live_settings.agents_extra.pinned_error.remove(id);
                            }
                        }
                        self.settings.pi_permission_modes = overview.pi_permission_modes;
                        self.live_settings.agents_overview = Some(overview);
                        self.live_settings.agents_overview_failed = false;
                        if matches!(
                            kind,
                            Some("harnessUninstall" | "harnessReinstall" | "harnessUpdateCli")
                        ) {
                            if self.settings.section == crate::settings::SectionId::Harnesses
                                && kind == Some("harnessUninstall")
                            {
                                self.settings
                                    .open_section(crate::settings::SectionId::Harnesses);
                            }
                            self.refresh_admin_harnesses(cx);
                        } else if kind == Some("remove") {
                            self.settings.confirm_remove_agent = false;
                            self.settings.subpage = None;
                            self.settings.scroll_epoch += 1;
                        } else if kind == Some("rename") {
                            self.settings.rename_agent_open = false;
                        }
                    } else {
                        let msg = localize_agent_error("request_failed", kind, self.theme);
                        if kind == Some("setPinned")
                            && let Some(id) = target
                        {
                            self.live_settings.agents_extra.pinned_error.insert(id, msg);
                        } else if matches!(kind, Some("check" | "reloadEnv" | "checkUpdates")) {
                            self.live_settings.agents_extra.last_env_error = Some(msg);
                        } else {
                            self.notice(msg, cx);
                        }
                    }
                    cx.notify();
                }
                Err(code) => {
                    let msg = localize_agent_error(&code, kind, self.theme);
                    if kind == Some("harnessUninstall") {
                        self.refresh_live_agents_overview(cx);
                        self.refresh_admin_harnesses(cx);
                        self.notice(msg, cx);
                    } else if kind == Some("add") {
                        self.settings.add_agent_error = Some(msg);
                    } else if kind == Some("agentKey")
                        && let Some(editor) = &mut self.settings.agent_key
                    {
                        editor.error = Some(msg);
                    } else if matches!(kind, Some("check" | "reloadEnv" | "checkUpdates")) {
                        if kind == Some("checkUpdates") && code == "agent_unavailable" {
                            self.live_settings.agents_extra.last_updates_note = Some(msg);
                            self.live_settings.agents_extra.last_env_error = None;
                        } else {
                            self.live_settings.agents_extra.last_env_error = Some(msg);
                        }
                    } else if kind == Some("setPinned") {
                        if code == "unsupported_op" {
                            self.live_settings.agents_extra.pinned_unsupported = true;
                            if let Some(id) = target.as_deref() {
                                self.live_settings.agents_extra.pinned_error.remove(id);
                            }
                        } else if let Some(id) = target {
                            self.live_settings.agents_extra.pinned_error.insert(id, msg);
                        } else {
                            self.notice(msg, cx);
                        }
                    } else {
                        self.notice(msg, cx);
                    }
                    cx.notify();
                }
            }
            return;
        }
        if self.handle_onboarding_save_response(token, &result, window, cx) {
            return;
        }
        let Some(pending) = self.live_settings.pending.take_if(|p| p.token == token) else {
            return;
        };
        let saved = result
            .ok()
            .and_then(|v| serde_json::from_value::<Snapshot>(v).ok());
        match (pending.sent, saved) {
            (None, Some(saved)) => {
                self.set_host_notification_badge(saved.notification_badge);
                self.live_settings.server_baseline = Some(updates::canonical_snapshot(&saved));
                if let Some(rev) = saved.revision {
                    self.live_settings.confirmed_revision = Some(rev);
                }
                self.install_preferences(&saved, window, cx);
                self.sync_idle_archive_from_settings(
                    saved.general.archive_inactive_days,
                    saved.general.archive_inactive_confirmed_days,
                );
                if !self.native_host() {
                    self.load_site_visits(cx);
                }
                self.apply_initial_live_board_view(&saved, cx);
                self.apply_initial_live_terminal_dock(&saved, cx);
                self.sync_live_settings(cx);
                let can_open_onboarding = self.restore_live_selection(&saved, window, cx);
                self.handle_initial_live_onboarding(&saved, can_open_onboarding, cx);
                if !self.native_host() {
                    self.load_live_account(cx);
                    self.ensure_live_plan_limits_loaded(cx);
                    self.refresh_live_agents_overview(cx);
                }
                self.refresh_today(cx);
            }
            (Some(sent), Some(saved)) => {
                self.live_settings.failed = false;
                let prev_cloud = self.settings.use_kettu_cloud;
                let prev_guided = self.settings.guided_questions;
                let market_changed = pending
                    .patch
                    .as_ref()
                    .is_some_and(|patch| patch.get("cloud").is_some());
                if updates::apply_patch_ack(
                    &mut self.live_settings,
                    &mut self.settings,
                    &sent,
                    pending.patch.as_ref(),
                    &saved,
                ) {
                    if prev_cloud != self.settings.use_kettu_cloud {
                        self.invalidate_live_sync(Some(window), cx);
                    }
                    if prev_guided != self.settings.guided_questions {
                        self.refresh_question_steps();
                    }
                    self.sync_ui_from_settings(window, cx);
                }
                self.sync_idle_archive_from_settings(
                    saved.general.archive_inactive_days,
                    saved.general.archive_inactive_confirmed_days,
                );
                if market_changed && self.live_market.overview.is_some() {
                    self.request_live_market_overview(cx);
                }
                // Edits made during the write form the next patch.
                if let Some(site) = self
                    .live_settings
                    .removing_link_site
                    .take_if(|site| !saved.thread.always_open_in.contains(site))
                {
                    self.notice(
                        self.theme
                            .setting("browser.rememberedSites.removed")
                            .replace("{{site}}", &site),
                        cx,
                    );
                    self.forget_site_visits(&site, cx);
                }
                self.sync_live_settings(cx);
                self.remember_live_selection(cx);
                if self.page == Page::Usage && self.live_usage.dirty {
                    self.ensure_live_usage_loaded(cx);
                }
                self.flush_live_project(cx);
            }
            (_, None) => {
                self.live_settings.removing_link_site = None;
                let changed = self.live_settings.baseline.take();
                self.live_settings.failed = true;
                if let Some(baseline) = changed
                    && let Ok(previous) = serde_json::from_value(baseline)
                {
                    self.install_preferences(&previous, window, cx);
                }
                self.notice(
                    self.theme
                        .tr("Could not save or load settings.", "设置读取或保存失败。"),
                    cx,
                );
            }
        }
        self.refresh_custom_draft_models();
        self.ensure_draft_options(cx);
        self.resolve_custom_draft_model(window, cx);
        self.check_initial_agent(cx);
    }
}

fn external_idle_archive_update(
    confirmed_revision: Option<u64>,
    data: &Value,
) -> Option<(Option<u16>, Option<u16>)> {
    let incoming_rev = data
        .get("revision")
        .and_then(Value::as_u64)
        .or_else(|| data["settings"]["revision"].as_u64());
    if matches!((confirmed_revision, incoming_rev), (Some(cur), Some(rev)) if rev <= cur) {
        return None;
    }
    let general = data.get("settings")?.get("general")?.as_object()?;
    let parse_days = |key: &str| {
        general
            .get(key)
            .and_then(Value::as_u64)
            .and_then(|v| u16::try_from(v).ok())
    };
    Some((
        parse_days("archiveInactiveDays"),
        parse_days("archiveInactiveConfirmedDays"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_language_survives_reconnect_until_an_explicit_choice() {
        for (zh, chosen) in [
            (true, LanguagePref::Chinese),
            (false, LanguagePref::English),
        ] {
            let mut s = Settings::default();
            let saved = capture(&s);
            let mut state = State {
                startup_language: Some(zh),
                server_baseline: Some(saved),
                ..State::default()
            };
            for _ in 0..2 {
                s.language = LanguagePref::System;
                state.apply_startup(&mut s);
                assert_eq!(s.language, chosen);
                assert_eq!(state.launch_language(), Some(zh));
                assert!(delta(state.baseline.as_ref().unwrap(), &capture(&s)).is_none());
            }
            state.select_language(chosen);
            let sent = capture(&s);
            let patch = delta(state.baseline.as_ref().unwrap(), &sent).unwrap();
            assert_eq!(patch, json!({"general":{"language":chosen}}));

            // A rejected write reloads the baseline and must restore the CLI locale.
            let rejected: Snapshot =
                serde_json::from_value(state.baseline.clone().unwrap()).unwrap();
            rejected.install(&mut s);
            state.apply_startup(&mut s);
            assert_eq!(s.language, chosen);
            assert_eq!(state.launch_language(), Some(zh));

            state.select_language(chosen);
            let accepted = serde_json::from_value(sent.clone()).unwrap();
            updates::apply_patch_ack(&mut state, &mut s, &sent, Some(&patch), &accepted);
            assert_eq!(state.launch_language(), None);
            s.language = LanguagePref::System;
            state.apply_startup(&mut s);
            assert_eq!(s.language, LanguagePref::System);
        }
    }

    #[test]
    fn welcome_language_is_saved_but_launch_flags_are_temporary() {
        let mut s = Settings::default();
        let mut state = State {
            startup_language: Some(true),
            startup_dark: Some(true),
            ..State::default()
        };
        state.apply_startup(&mut s);
        assert_eq!(s.language, LanguagePref::Chinese);
        assert_eq!(s.color_mode, ColorMode::Dark);
        assert_eq!(delta(state.baseline.as_ref().unwrap(), &capture(&s)), None);
        state.startup_language = Some(false);
        state.select_welcome_language(LanguagePref::System);
        state.apply_startup(&mut s);
        assert_eq!(s.language, LanguagePref::System);
        assert_eq!(
            delta(state.baseline.as_ref().unwrap(), &capture(&s)),
            Some(json!({"general":{"language":"system"}}))
        );
        s.language = LanguagePref::English;
        state.apply_startup(&mut s);
        assert_eq!(s.language, LanguagePref::English);
        assert_eq!(delta(state.baseline.as_ref().unwrap(), &capture(&s)), None);
    }

    #[test]
    fn preferences_only_send_changes_since_last_ack() {
        let mut settings = Settings::default();
        let original = capture(&settings);
        assert!(delta(&original, &original).is_none());
        settings.terminal_font_size = 14;
        let saving = capture(&settings);
        assert_eq!(
            delta(&original, &saving),
            Some(json!({"terminal":{"fontSize":14}}))
        );
        settings.sidebar_pages[4] = false;
        settings.language = LanguagePref::Chinese;
        let changed = capture(&settings);
        assert_eq!(
            delta(&saving, &changed),
            Some(json!({
                "appearance":{"sidebarHidden":["usage"]},"general":{"language":"zh-CN"}
            }))
        );
    }

    #[test]
    fn remote_desktop_sidebar_entry_round_trips_in_live_settings() {
        let mut payload = capture(&Settings::default());
        payload["appearance"]["sidebarHidden"] = json!(["remoteDesktop"]);
        let saved: Snapshot = serde_json::from_value(payload).unwrap();
        let mut settings = Settings::default();
        saved.install(&mut settings);
        let index = crate::sidebar::SIDEBAR_PAGES
            .iter()
            .position(|page| *page == crate::Page::RemoteDesktop)
            .unwrap();
        assert!(!settings.sidebar_pages[index]);
        let hidden = capture(&settings);
        assert_eq!(
            hidden["appearance"]["sidebarHidden"],
            json!(["remoteDesktop"])
        );
        settings.sidebar_pages[index] = true;
        assert_eq!(
            delta(&hidden, &capture(&settings)),
            Some(json!({"appearance":{"sidebarHidden":[]}}))
        );
    }

    #[test]
    fn zoom_follows_shared_settings_steps() {
        assert_eq!(step_zoom(110, true), 125);
        assert_eq!(step_zoom(150, false), 125);
        assert_eq!(step_zoom(80, false), 80);
        assert_eq!(step_zoom(150, true), 175);
        assert_eq!(step_zoom(175, true), 200);
        assert_eq!(step_zoom(200, true), 200);
    }

    #[test]
    fn new_general_appearance_and_host_fields_round_trip_and_patch_minimally() {
        let mut settings = Settings::default();
        settings.scratch_session_subdirs = false;
        settings.auto_translate_thoughts = true;
        settings.activity_sidebar = true;
        settings.sidebar_activity_time = false;
        settings.background_motion = true;
        settings.mac_sync_app_bundle_icon = true;
        settings.ui_size = 15;
        settings.text_size = 18;
        settings.code_size = 14;
        settings.code_ligatures = true;
        settings.trust_in_kettu_look = true;
        settings.notify_plugins = false;
        settings.notification_island = false;
        settings.idle_compact = true;
        settings.check_agents = false;
        let encoded = capture(&settings);
        assert_eq!(encoded["general"]["scratchSessionSubdirs"], json!(false));
        assert_eq!(encoded["thread"]["autoTranslateThoughts"], json!(true));
        assert_eq!(encoded["appearance"]["sidebarStyle"], json!("activity"));
        assert_eq!(encoded["appearance"]["sidebarActivityTime"], json!(false));
        assert_eq!(encoded["appearance"]["backgroundMotion"], json!(true));
        assert_eq!(encoded["appearance"]["macSyncAppBundleIcon"], json!(true));
        assert_eq!(encoded["appearance"]["uiSize"], json!(15));
        assert_eq!(encoded["appearance"]["textSize"], json!(18));
        assert_eq!(encoded["appearance"]["codeSize"], json!(14));
        assert_eq!(encoded["appearance"]["codeLigatures"], json!(true));
        assert_eq!(encoded["appearance"]["trustInKettuLook"], json!(true));
        assert_eq!(encoded["notifications"]["plugins"], json!(false));
        assert_eq!(encoded["notifications"]["island"], json!(false));
        assert_eq!(encoded["idleSessions"]["compact"], json!(true));
        assert_eq!(encoded["updates"]["checkAgents"], json!(false));

        let saved: Snapshot = serde_json::from_value(encoded.clone()).unwrap();
        let mut restored = Settings::default();
        saved.install(&mut restored);
        assert!(!restored.scratch_session_subdirs);
        assert!(restored.auto_translate_thoughts);
        assert!(restored.activity_sidebar);
        assert!(!restored.sidebar_activity_time);
        assert!(restored.background_motion);
        assert!(restored.mac_sync_app_bundle_icon);
        assert_eq!(restored.ui_size, 15);
        assert_eq!(restored.text_size, 18);
        assert_eq!(restored.code_size, 14);
        assert!(restored.code_ligatures);
        assert!(restored.trust_in_kettu_look);
        assert!(!restored.notify_plugins);
        assert!(!restored.notification_island);
        assert!(restored.idle_compact);
        assert!(!restored.check_agents);
        assert_eq!(delta(&encoded, &capture(&restored)), None);

        settings.ui_size = 16;
        settings.code_ligatures = false;
        settings.activity_sidebar = false;
        settings.check_agents = true;
        assert_eq!(
            delta(&encoded, &capture(&settings)),
            Some(json!({
                "appearance": {
                    "uiSize": 16,
                    "codeLigatures": false,
                    "sidebarStyle": "classic",
                },
                "updates": {
                    "checkAgents": true,
                },
            }))
        );
    }

    #[test]
    fn legacy_snapshot_omitting_new_fields_and_using_named_sizes_loads_defaults() {
        let mut legacy = capture(&Settings::default());
        legacy["general"]
            .as_object_mut()
            .unwrap()
            .remove("scratchSessionSubdirs");
        legacy["thread"]
            .as_object_mut()
            .unwrap()
            .remove("autoTranslateThoughts");
        let app = legacy["appearance"].as_object_mut().unwrap();
        for key in [
            "sidebarStyle",
            "sidebarActivityTime",
            "backgroundMotion",
            "macSyncAppBundleIcon",
            "uiSize",
            "codeLigatures",
            "trustInKettuLook",
        ] {
            app.remove(key);
        }
        app.insert("textSize".into(), json!("large"));
        app.insert("codeSize".into(), json!("small"));
        legacy["notifications"]
            .as_object_mut()
            .unwrap()
            .remove("plugins");
        legacy["notifications"]
            .as_object_mut()
            .unwrap()
            .remove("island");
        legacy["idleSessions"]
            .as_object_mut()
            .unwrap()
            .remove("compact");
        legacy.as_object_mut().unwrap().remove("updates");

        let saved: Snapshot = serde_json::from_value(legacy).unwrap();
        let mut settings = Settings::default();
        settings.scratch_session_subdirs = false;
        settings.auto_translate_thoughts = true;
        settings.activity_sidebar = true;
        settings.sidebar_activity_time = false;
        settings.background_motion = true;
        settings.mac_sync_app_bundle_icon = true;
        settings.ui_size = 16;
        settings.text_size = 12;
        settings.code_size = 20;
        settings.code_ligatures = true;
        settings.trust_in_kettu_look = true;
        settings.notify_plugins = false;
        settings.notification_island = false;
        settings.idle_compact = true;
        settings.check_agents = false;
        saved.install(&mut settings);
        assert!(settings.scratch_session_subdirs);
        assert!(!settings.auto_translate_thoughts);
        assert!(!settings.activity_sidebar);
        assert!(settings.sidebar_activity_time);
        assert!(!settings.background_motion);
        assert!(!settings.mac_sync_app_bundle_icon);
        assert_eq!(settings.ui_size, DEFAULT_UI_SIZE);
        assert_eq!(settings.text_size, 16);
        assert_eq!(settings.code_size, 11);
        assert!(!settings.code_ligatures);
        assert!(!settings.trust_in_kettu_look);
        assert!(settings.notify_plugins);
        assert!(settings.notification_island);
        assert!(!settings.idle_compact);
        assert!(settings.check_agents);

        // Legacy numeric code offsets (-1/0/+1) and out-of-range uiSize fall back cleanly.
        let mut offset_payload = capture(&Settings::default());
        offset_payload["appearance"]["uiSize"] = json!(99);
        offset_payload["appearance"]["codeSize"] = json!(-1);
        let parsed: Snapshot = serde_json::from_value(offset_payload).unwrap();
        let mut migrated = Settings::default();
        parsed.install(&mut migrated);
        assert_eq!(migrated.ui_size, DEFAULT_UI_SIZE);
        assert_eq!(migrated.code_size, 11);
    }

    #[test]
    fn effective_project_prefers_pending_user_choice_over_saved_value() {
        let mut state = State::default();
        assert_eq!(state.effective_project(), None);
        state.last_project = Some("/work/kettu".into());
        assert_eq!(state.effective_project(), Some("/work/kettu"));
        state.desired_project = Some(None);
        assert_eq!(state.effective_project(), None);
        state.desired_project = Some(Some("/work/pinara".into()));
        assert_eq!(state.effective_project(), Some("/work/pinara"));

        let mut payload = capture(&Settings::default());
        payload["lastSession"] = json!(null);
        payload["lastProject"] = json!("/work/kettu");
        let saved: Snapshot = serde_json::from_value(payload).unwrap();
        assert_eq!(saved.last_project.as_deref(), Some("/work/kettu"));
    }

    #[test]
    fn shared_fields_round_trip_and_sound_patch_preserves_other_scenarios() {
        let mut payload = capture(&Settings::default());
        payload["general"]["newSessionList"] = json!("artifacts");
        payload["appearance"]["codeBlockExpand"] = json!(true);
        payload["thread"]["autoExpandDepth"] = json!("full");
        payload["thread"]["outlineSummaries"] = json!(false);
        payload["thread"]["webLinkPreviews"] = json!(false);
        payload["thread"]["promptCacheDropNotice"] = json!(true);
        payload["thread"]["autoHideFloatingBoard"] = json!(false);
        payload["thread"]["thoughtExpand"] = json!("expanded");
        payload["notifications"]["routines"] = json!(false);
        payload["notifications"]["botWork"] = json!(true);
        payload["notifications"]["updates"] = json!(false);
        payload["notifications"]["planLimits"] = json!(false);
        payload["notifications"]["soundTiming"] = json!("always");
        payload["notifications"]["sounds"] = json!({
            "approval": "chime",
            "turnEnded": "tink",
            "bot": "basso",
            "subtask": "pop",
            "error": "none"
        });

        let saved: Snapshot = serde_json::from_value(payload).unwrap();
        let mut settings = Settings::default();
        saved.install(&mut settings);
        assert_eq!(settings.new_session_list, 1);
        assert!(settings.expand_long_code_blocks);
        assert_eq!(settings.auto_expand_depth, 2);
        assert!(!settings.outline_summaries);
        assert!(!settings.web_link_previews);
        assert!(settings.prompt_cache_drop_notice);
        assert!(!settings.auto_hide_floating_board);
        assert_eq!(settings.thinking_mode, 1);
        assert!(!settings.notify_routines);
        assert!(settings.notify_bot_work);
        assert!(!settings.notify_updates);
        assert!(!settings.notify_plan_limits);
        assert!(settings.notify_sound_always);
        use crate::settings::sounds::{Preset, Scenario};
        assert_eq!(settings.notify_sounds[Scenario::Approval], Preset::Chime);
        assert_eq!(settings.notify_sounds[Scenario::TurnEnded], Preset::Tink);
        assert_eq!(settings.notify_sounds[Scenario::Bot], Preset::Basso);
        assert_eq!(settings.notify_sounds[Scenario::Subtask], Preset::Pop);
        assert_eq!(settings.notify_sounds[Scenario::Error], Preset::None);

        let baseline = updates::canonical_snapshot(&saved);
        assert_eq!(delta(&baseline, &capture(&settings)), None);

        // Changing approval tone emits only the approval key so other scenarios stay intact.
        settings.notify_sounds[Scenario::Approval] = Preset::None;
        settings.new_session_list = 2;
        settings.auto_expand_depth = 0;
        assert_eq!(
            delta(&baseline, &capture(&settings)),
            Some(json!({
                "general": {"newSessionList": "off"},
                "thread": {"autoExpandDepth": "groups"},
                "notifications": {"sounds": {"approval": "none"}}
            }))
        );
    }

    #[test]
    fn launch_context_guards_pending_input_reconnect_and_explicit_navigation() {
        let fresh = LaunchContext {
            first_startup: true,
            host_ready: true,
            on_chat_page: true,
            no_overlay: true,
            no_pane: true,
            no_onboarding: true,
            not_split: true,
            on_initial_draft: true,
            no_project: true,
            no_desired_project: true,
            has_pending_input: false,
        };
        assert!(fresh.untouched_draft());
        assert!(fresh.can_displace_draft());

        // Pending input (attachments / IME preedit / picker / menu / text) blocks
        // displacing the draft with restored layout or onboarding while still
        // permitting default draft project selection.
        let typing = LaunchContext {
            has_pending_input: true,
            ..fresh
        };
        assert!(typing.untouched_draft());
        assert!(!typing.can_displace_draft());

        // Reconnect, explicit project choice, active session, split, pane, or overlay
        // block both draft displacement and default project overwrite.
        for blocked in [
            LaunchContext {
                first_startup: false,
                ..fresh
            },
            LaunchContext {
                no_desired_project: false,
                ..fresh
            },
            LaunchContext {
                no_project: false,
                ..fresh
            },
            LaunchContext {
                on_initial_draft: false,
                ..fresh
            },
            LaunchContext {
                not_split: false,
                ..fresh
            },
            LaunchContext {
                no_overlay: false,
                ..fresh
            },
            LaunchContext {
                no_pane: false,
                ..fresh
            },
        ] {
            assert!(!blocked.untouched_draft());
            assert!(!blocked.can_displace_draft());
        }
    }

    #[test]
    fn session_key_eligibility_rejects_unavailable_errored_and_draft_sessions() {
        assert_eq!(session_key_if_eligible(true, false, None), None);
        assert_eq!(
            session_key_if_eligible(true, false, Some("sess-1")),
            Some("sess-1")
        );
        // Archived or unlisted (`session_available() == false`) must never bind.
        assert_eq!(session_key_if_eligible(false, false, Some("sess-1")), None);
        // Errored sessions must never bind.
        assert_eq!(session_key_if_eligible(true, true, Some("sess-1")), None);
    }

    #[test]
    fn idle_archive_settings_parse_and_respect_revision_guard() {
        let mut raw = capture(&Settings::default());
        raw["general"]["archiveInactiveDays"] = json!(14);
        raw["general"]["archiveInactiveConfirmedDays"] = json!(30);
        let snap: Snapshot = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(snap.general.archive_inactive_days, Some(14));
        assert_eq!(snap.general.archive_inactive_confirmed_days, Some(30));

        // Stale external revision is ignored; newer revision extracts both fields.
        let event = json!({
            "event": "updated",
            "revision": 5,
            "settings": raw,
        });
        assert_eq!(external_idle_archive_update(Some(5), &event), None);
        assert_eq!(external_idle_archive_update(Some(6), &event), None);
        assert_eq!(
            external_idle_archive_update(Some(4), &event),
            Some((Some(14), Some(30)))
        );

        let cleared = json!({
            "event": "updated",
            "revision": 7,
            "settings": {
                "general": {
                    "archiveInactiveDays": null,
                    "archiveInactiveConfirmedDays": null
                }
            }
        });
        assert_eq!(
            external_idle_archive_update(Some(6), &cleared),
            Some((None, None))
        );
    }

    #[test]
    fn synced_windows_settings_round_trip_default_and_patch_minimally() {
        use crate::settings::{PluginNoticeChoice, sounds::Preset};

        let mut settings = Settings::default();
        assert!(!settings.minimize_on_close);
        assert!(!settings.effort_translated);
        assert!(settings.notify_plugin_kinds.is_empty());
        assert!(settings.remote_desktop.share_clipboard);

        settings.keep_in_tray = true;
        settings.minimize_on_close = true;
        settings.effort_translated = true;
        settings.notify_plugin_kinds.insert(
            "acme.alerts/deploy".to_owned(),
            PluginNoticeChoice {
                sound: Some(Preset::Chime),
                when: Some("background".to_owned()),
            },
        );
        settings.remote_desktop.share_clipboard = false;

        let encoded = capture(&settings);
        assert_eq!(encoded["general"]["background"], json!(true));
        assert_eq!(encoded["general"]["minimizeOnClose"], json!(true));
        assert_eq!(encoded["appearance"]["effortTranslated"], json!(true));
        assert_eq!(
            encoded["notifications"]["pluginKinds"],
            json!({
                "acme.alerts/deploy": { "sound": "chime", "when": "background" }
            })
        );
        assert_eq!(encoded["remoteDesktop"]["shareClipboard"], json!(false));

        let saved: Snapshot = serde_json::from_value(encoded.clone()).unwrap();
        let mut restored = Settings::default();
        saved.install(&mut restored);
        assert!(restored.keep_in_tray);
        assert!(restored.minimize_on_close);
        assert!(restored.effort_translated);
        assert_eq!(
            restored.notify_plugin_kinds.get("acme.alerts/deploy"),
            Some(&PluginNoticeChoice {
                sound: Some(Preset::Chime),
                when: Some("background".to_owned()),
            })
        );
        assert!(!restored.remote_desktop.share_clipboard);
        assert_eq!(delta(&encoded, &capture(&restored)), None);

        // Minimal delta only emits changed keys.
        restored.minimize_on_close = false;
        restored.remote_desktop.share_clipboard = true;
        assert_eq!(
            delta(&encoded, &capture(&restored)),
            Some(json!({
                "general": { "minimizeOnClose": false },
                "remoteDesktop": { "shareClipboard": true },
            }))
        );

        // Legacy snapshots omitting the new fields fall back cleanly to defaults.
        let mut legacy = capture(&Settings::default());
        legacy["general"]
            .as_object_mut()
            .unwrap()
            .remove("minimizeOnClose");
        legacy["appearance"]
            .as_object_mut()
            .unwrap()
            .remove("effortTranslated");
        legacy["notifications"]
            .as_object_mut()
            .unwrap()
            .remove("pluginKinds");
        legacy.as_object_mut().unwrap().remove("remoteDesktop");
        let parsed: Snapshot = serde_json::from_value(legacy).unwrap();
        let mut from_legacy = settings;
        parsed.install(&mut from_legacy);
        assert!(!from_legacy.minimize_on_close);
        assert!(!from_legacy.effort_translated);
        assert!(from_legacy.notify_plugin_kinds.is_empty());
        assert!(from_legacy.remote_desktop.share_clipboard);
    }

    #[test]
    fn reply_cards_round_trip_normalizes_and_patches_minimally() {
        let mut settings = Settings::default();
        assert_eq!(settings.reply_cards, "auto");
        let default_payload = capture(&settings);
        assert_eq!(default_payload["general"]["replyCards"], json!("auto"));

        for mode in ["ask", "off", "auto"] {
            let mut payload = capture(&Settings::default());
            payload["general"]["replyCards"] = json!(mode);
            let saved: Snapshot = serde_json::from_value(payload).unwrap();
            saved.install(&mut settings);
            assert_eq!(settings.reply_cards, mode);
            let baseline = updates::canonical_snapshot(&saved);
            assert_eq!(delta(&baseline, &capture(&settings)), None);
        }

        // Minimal delta emits only replyCards when switched.
        let baseline = capture(&Settings::default());
        settings.reply_cards = "off".to_owned();
        assert_eq!(
            delta(&baseline, &capture(&settings)),
            Some(json!({ "general": { "replyCards": "off" } }))
        );

        // Missing or invalid values fall back to "auto".
        let mut legacy = capture(&Settings::default());
        legacy["general"]
            .as_object_mut()
            .unwrap()
            .remove("replyCards");
        let parsed: Snapshot = serde_json::from_value(legacy).unwrap();
        parsed.install(&mut settings);
        assert_eq!(settings.reply_cards, "auto");

        let mut invalid = capture(&Settings::default());
        invalid["general"]["replyCards"] = json!("unexpected");
        let parsed: Snapshot = serde_json::from_value(invalid).unwrap();
        settings.reply_cards = "off".to_owned();
        parsed.install(&mut settings);
        assert_eq!(settings.reply_cards, "auto");
    }
}
