//! Live routines state, host service responses, validation and diffing for GPUI `--live`.
use std::collections::HashMap;

use gpui::{AppContext as _, Context, Entity, PathPromptOptions, Subscription, Window};
use gpui_component::input::{InputEvent, InputState, TextareaState};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

use crate::catalog::RoutineOwnerFilter;
use crate::catalog::data::{PermLevel, RoutineExample, ScheduleKind, weekday_short};
use crate::host::live::Availability;
use crate::ui::Theme;
use crate::{Page, Workbench};

pub(crate) const TIME_LIMIT_CHOICES: [u32; 5] = [15, 30, 60, 120, 240];
pub(crate) const KEPT_SESSION_CHOICES: [u32; 5] = [10, 25, 50, 100, 200];
pub(crate) const EVERY_MINUTE_CHOICES: [u32; 6] = [15, 30, 60, 180, 360, 720];
const MAX_NAME_CHARS: usize = 120;
const MAX_PROMPT_CHARS: usize = 100_000;
const MAX_READ_ROOTS: usize = 20;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireAgent {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) harness_id: String,
    pub(crate) state: Availability,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireProject {
    pub(crate) path: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) missing: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireProblem {
    pub(crate) reason: String,
    #[serde(default)]
    pub(crate) backup_name: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WirePause {
    pub(crate) agent_id: String,
    pub(crate) window: String,
    pub(crate) used_percent: Option<f64>,
    pub(crate) resets_at: Option<i64>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireUnseen {
    #[serde(default)]
    pub(crate) failed: usize,
    #[serde(default)]
    pub(crate) ended: usize,
}

impl WireUnseen {
    pub(crate) fn total(&self) -> usize {
        self.failed.saturating_add(self.ended)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireScope {
    pub(crate) level: String,
    pub(crate) web: bool,
}

impl WireScope {
    pub(crate) fn from_perm(level: PermLevel, web: bool) -> Self {
        Self {
            level: match level {
                PermLevel::ReadOnly => "read".into(),
                PermLevel::EditProject => "edit".into(),
                PermLevel::RunCommands => "commands".into(),
            },
            web,
        }
    }

    pub(crate) fn perm_level(&self) -> PermLevel {
        match self.level.as_str() {
            "edit" => PermLevel::EditProject,
            "commands" => PermLevel::RunCommands,
            _ => PermLevel::ReadOnly,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(crate) enum WireSchedule {
    Once {
        at: String,
        #[serde(rename = "timeZone", default, skip_serializing_if = "Option::is_none")]
        time_zone: Option<String>,
    },
    Every {
        minutes: u32,
        from: i64,
    },
    Weekly {
        days: Vec<u8>,
        time: String,
        #[serde(rename = "timeZone", default, skip_serializing_if = "Option::is_none")]
        time_zone: Option<String>,
    },
    Cron {
        expression: String,
        #[serde(rename = "timeZone", default, skip_serializing_if = "Option::is_none")]
        time_zone: Option<String>,
    },
}

impl WireSchedule {
    pub(crate) fn display(&self, t: Theme) -> String {
        match self {
            Self::Once { at, .. } => {
                let (date, time) = split_once_at(at);
                let short = time.strip_prefix('0').unwrap_or(time);
                if t.zh {
                    format!("{date} {short}，仅一次")
                } else {
                    format!("{date}, {short} once")
                }
            }
            Self::Every { minutes, from } => {
                let dur = format_every_minutes(*minutes, t);
                let dt = local_datetime(*from);
                let clock = format!("{:02}:{:02}", dt.hour(), dt.minute());
                let short = clock.strip_prefix('0').unwrap_or(&clock);
                if t.zh {
                    format!("每 {dur}，从 {short} 起算")
                } else {
                    format!("Every {dur} from {short}")
                }
            }
            Self::Weekly { days, time, .. } => {
                let short = time.strip_prefix('0').unwrap_or(time);
                if days.len() == 7 {
                    if t.zh {
                        format!("每天 {short}")
                    } else {
                        format!("Daily {short}")
                    }
                } else if *days == [1, 2, 3, 4, 5] {
                    if t.zh {
                        format!("工作日 {short}")
                    } else {
                        format!("Weekdays {short}")
                    }
                } else if days.is_empty() {
                    t.tr("Select days", "请选择星期").to_owned()
                } else {
                    let names: Vec<&str> = days.iter().map(|&d| weekday_short(d, t)).collect();
                    format!("{} {short}", names.join(t.tr(", ", "、")))
                }
            }
            Self::Cron { expression, .. } => format!("Cron {}", expression.trim()),
        }
    }

    pub(crate) fn time_zone(&self) -> Option<&str> {
        match self {
            Self::Once { time_zone, .. }
            | Self::Weekly { time_zone, .. }
            | Self::Cron { time_zone, .. } => time_zone.as_deref(),
            Self::Every { .. } => None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireRun {
    pub(crate) id: String,
    pub(crate) routine_id: String,
    pub(crate) trigger: String,
    pub(crate) scheduled_for: Option<i64>,
    #[serde(default)]
    pub(crate) count: usize,
    pub(crate) status: String,
    pub(crate) reason: Option<String>,
    pub(crate) session_id: Option<String>,
    pub(crate) session_title: Option<String>,
    #[serde(default)]
    pub(crate) session_archived: bool,
    pub(crate) started_at: Option<i64>,
    pub(crate) ended_at: Option<i64>,
    #[serde(default)]
    pub(crate) working_ms: u64,
    #[serde(default)]
    pub(crate) stop_reason: Option<String>,
    #[serde(default)]
    pub(crate) has_error: bool,
    pub(crate) summary: Option<String>,
    #[serde(default)]
    pub(crate) changed_files_count: usize,
}

impl WireRun {
    pub(crate) fn is_active(&self) -> bool {
        matches!(
            self.status.as_str(),
            "queued" | "starting" | "running" | "waiting"
        )
    }

    pub(crate) fn is_failed_without_session(&self) -> bool {
        self.session_id.is_none()
            && matches!(self.status.as_str(), "failed" | "timed_out" | "interrupted")
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireRoutine {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) prompt: String,
    pub(crate) agent_id: String,
    pub(crate) project_path: Option<String>,
    pub(crate) project_name: Option<String>,
    pub(crate) enabled: bool,
    pub(crate) state: String,
    pub(crate) schedule: WireSchedule,
    pub(crate) scope: WireScope,
    #[serde(default)]
    pub(crate) allow_subsessions: bool,
    #[serde(default)]
    pub(crate) report_policy: Option<String>,
    pub(crate) time_limit_minutes: u32,
    pub(crate) kept_run_sessions: u32,
    pub(crate) next_run_at: Option<i64>,
    pub(crate) pause: Option<WirePause>,
    pub(crate) active_run: Option<WireRun>,
    pub(crate) last_run: Option<WireRun>,
    #[serde(default)]
    pub(crate) unseen: WireUnseen,
    #[serde(default)]
    pub(crate) runs: usize,
    #[serde(default)]
    pub(crate) sessions: usize,
    #[serde(default)]
    pub(crate) bot_id: Option<String>,
    #[serde(default)]
    pub(crate) inherit_bot_agent: bool,
    #[serde(default)]
    pub(crate) read_roots: Vec<String>,
    #[serde(default)]
    pub(crate) read_roots_count: usize,
    #[serde(default)]
    pub(crate) permission_mode: Option<String>,
    #[serde(default)]
    pub(crate) options_count: usize,
}

impl WireRoutine {
    pub(crate) fn has_advanced_fields(&self) -> bool {
        self.bot_id.is_some()
            || !self.read_roots.is_empty()
            || self.read_roots_count > 0
            || self.permission_mode.is_some()
            || self.options_count > 0
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct RunsCache {
    pub(crate) runs: Vec<WireRun>,
    pub(crate) older: Option<i64>,
    pub(crate) loaded: bool,
    pub(crate) loading: bool,
    pub(crate) error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum LiveView {
    #[default]
    List,
    Detail(String),
    NewDraft,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ConfirmAction {
    Delete {
        routine_id: String,
        name: String,
        sessions: usize,
    },
    TrimKept {
        routine_id: String,
        kept: u32,
        removing: usize,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DraftError {
    EmptyPrompt,
    PromptTooLong,
    NameTooLong,
    MissingAgent,
    UnsupportedReadRoots,
    InvalidTime,
    InvalidDate,
    EmptyDays,
    InvalidEvery,
    InvalidCron,
    InvalidTimeLimit,
    InvalidKeptSessions,
}

impl DraftError {
    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::EmptyPrompt => t.tr("Enter a prompt before saving.", "保存前请填写提示词。"),
            Self::PromptTooLong => t.tr(
                "Prompt exceeds 100,000 characters.",
                "提示词超过 100,000 个字符。",
            ),
            Self::NameTooLong => t.tr("Name exceeds 120 characters.", "名称不能超过 120 个字符。"),
            Self::MissingAgent => t.tr("Choose an available agent.", "请选择一个可用的智能体。"),
            Self::UnsupportedReadRoots => t.tr(
                "Remove extra read-only folders before saving. This host cannot use them.",
                "当前主机不支持额外只读目录，请移除后再保存。",
            ),
            Self::InvalidTime => t.tr(
                "Enter a valid time in HH:mm format.",
                "请输入合法时间（HH:mm）。",
            ),
            Self::InvalidDate => t.tr(
                "Enter a valid date in YYYY-MM-DD format.",
                "请输入合法日期（YYYY-MM-DD）。",
            ),
            Self::EmptyDays => t.tr("Choose at least one weekday.", "请至少选择一个星期。"),
            Self::InvalidEvery => t.tr(
                "Interval must be between 5 and 720 minutes.",
                "间隔需在 5 到 720 分钟之间。",
            ),
            Self::InvalidCron => t.tr(
                "Enter a valid 5-field cron expression or macro.",
                "请输入合法的 5 段 Cron 表达式或宏。",
            ),
            Self::InvalidTimeLimit => {
                t.tr("Choose a supported time limit.", "请选择支持的时间限制。")
            }
            Self::InvalidKeptSessions => t.tr(
                "Choose a supported kept-session count.",
                "请选择支持的保留会话数。",
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LiveDraft {
    pub(crate) name: String,
    pub(crate) prompt: String,
    pub(crate) agent_id: String,
    pub(crate) project_path: Option<String>,
    pub(crate) schedule_kind: ScheduleKind,
    pub(crate) days: Vec<u8>,
    pub(crate) time: String,
    pub(crate) once_date: String,
    pub(crate) every_minutes: u32,
    pub(crate) every_from: Option<i64>,
    pub(crate) cron_expr: String,
    pub(crate) preserved_time_zone: Option<String>,
    pub(crate) perm_level: PermLevel,
    pub(crate) web_access: bool,
    pub(crate) permission_mode: Option<String>,
    pub(crate) allow_subsessions: bool,
    pub(crate) report_policy: String,
    pub(crate) read_roots: Vec<String>,
    pub(crate) bot_id: Option<String>,
    pub(crate) inherit_bot_agent: bool,
    pub(crate) time_limit_minutes: u32,
    pub(crate) kept_run_sessions: u32,
}

impl Default for LiveDraft {
    fn default() -> Self {
        let dt = local_datetime(now_ms());
        let once_date = format!("{:04}-{:02}-{:02}", dt.year(), dt.month() as u8, dt.day());
        Self {
            name: String::new(),
            prompt: String::new(),
            agent_id: String::new(),
            project_path: None,
            schedule_kind: ScheduleKind::Weekly,
            days: vec![1, 2, 3, 4, 5],
            time: "09:00".into(),
            once_date,
            every_minutes: 60,
            every_from: None,
            cron_expr: "0 9 * * 1-5".into(),
            preserved_time_zone: None,
            perm_level: PermLevel::ReadOnly,
            web_access: false,
            permission_mode: None,
            allow_subsessions: false,
            report_policy: "always".into(),
            read_roots: Vec::new(),
            bot_id: None,
            inherit_bot_agent: false,
            time_limit_minutes: 60,
            kept_run_sessions: 100,
        }
    }
}

impl LiveDraft {
    pub(crate) fn from_routine(r: &WireRoutine) -> Self {
        let mut draft = Self {
            name: r.name.clone(),
            prompt: r.prompt.clone(),
            agent_id: r.agent_id.clone(),
            project_path: r.project_path.clone(),
            preserved_time_zone: r.schedule.time_zone().map(str::to_owned),
            perm_level: r.scope.perm_level(),
            web_access: r.scope.web,
            permission_mode: r.permission_mode.clone(),
            allow_subsessions: r.allow_subsessions,
            report_policy: r
                .report_policy
                .clone()
                .unwrap_or_else(|| "always".to_owned()),
            read_roots: r.read_roots.clone(),
            bot_id: r.bot_id.clone(),
            inherit_bot_agent: r.inherit_bot_agent,
            time_limit_minutes: r.time_limit_minutes,
            kept_run_sessions: r.kept_run_sessions,
            ..Self::default()
        };
        match &r.schedule {
            WireSchedule::Once { at, .. } => {
                let (d, t) = split_once_at(at);
                draft.schedule_kind = ScheduleKind::Once;
                draft.once_date = d.to_owned();
                draft.time = t.to_owned();
            }
            WireSchedule::Every { minutes, from } => {
                draft.schedule_kind = ScheduleKind::Every;
                draft.every_minutes = *minutes;
                draft.every_from = Some(*from);
                let dt = local_datetime(*from);
                draft.time = format!("{:02}:{:02}", dt.hour(), dt.minute());
            }
            WireSchedule::Weekly { days, time, .. } => {
                let mut sorted = days.clone();
                sorted.sort_unstable();
                sorted.dedup();
                draft.schedule_kind = if sorted.len() == 7 {
                    ScheduleKind::Daily
                } else {
                    ScheduleKind::Weekly
                };
                draft.days = sorted;
                draft.time = time.clone();
            }
            WireSchedule::Cron { expression, .. } => {
                draft.schedule_kind = ScheduleKind::Cron;
                draft.cron_expr = expression.clone();
            }
        }
        draft
    }

    pub(crate) fn from_example(
        ex: &RoutineExample,
        t: Theme,
        agent_id: String,
        project_path: Option<String>,
    ) -> Self {
        let mut draft = Self {
            name: t.tr(ex.name_en, ex.name_zh).to_owned(),
            prompt: t.tr(ex.prompt_en, ex.prompt_zh).to_owned(),
            agent_id,
            project_path,
            schedule_kind: ex.schedule.kind,
            days: ex.schedule.days.clone(),
            time: ex.schedule.time.clone(),
            every_minutes: (ex.schedule.every_hours * 60).clamp(5, 720),
            cron_expr: ex.schedule.cron_expr.clone(),
            perm_level: ex.perm_level,
            web_access: ex.web_access,
            ..Self::default()
        };
        if draft.schedule_kind == ScheduleKind::Daily {
            draft.days = vec![0, 1, 2, 3, 4, 5, 6];
        }
        draft
    }

    pub(crate) fn build_schedule(&self, now_ms_val: i64) -> Result<WireSchedule, DraftError> {
        let tz = self.preserved_time_zone.clone();
        match self.schedule_kind {
            ScheduleKind::Daily => {
                validate_clock(&self.time)?;
                Ok(WireSchedule::Weekly {
                    days: vec![0, 1, 2, 3, 4, 5, 6],
                    time: self.time.trim().to_owned(),
                    time_zone: tz,
                })
            }
            ScheduleKind::Weekly => {
                validate_clock(&self.time)?;
                let mut days = self.days.clone();
                days.sort_unstable();
                days.dedup();
                if days.is_empty() || days.iter().any(|&d| d > 6) {
                    return Err(DraftError::EmptyDays);
                }
                Ok(WireSchedule::Weekly {
                    days,
                    time: self.time.trim().to_owned(),
                    time_zone: tz,
                })
            }
            ScheduleKind::Once => {
                let date = parse_ymd(self.once_date.trim())?;
                let (h, m) = parse_clock(self.time.trim())?;
                let at = format!(
                    "{:04}-{:02}-{:02}T{:02}:{:02}",
                    date.year(),
                    date.month() as u8,
                    date.day(),
                    h,
                    m
                );
                Ok(WireSchedule::Once { at, time_zone: tz })
            }
            ScheduleKind::Every => {
                if !(5..=720).contains(&self.every_minutes) {
                    return Err(DraftError::InvalidEvery);
                }
                let (h, m) = parse_clock(self.time.trim())?;
                let from = match self.every_from {
                    Some(existing)
                        if {
                            let dt = local_datetime(existing);
                            dt.hour() == h && dt.minute() == m
                        } =>
                    {
                        existing
                    }
                    _ => today_local_at_ms(now_ms_val, h, m),
                };
                Ok(WireSchedule::Every {
                    minutes: self.every_minutes,
                    from,
                })
            }
            ScheduleKind::Cron => {
                let expr = self.cron_expr.trim();
                if !looks_like_cron(expr) {
                    return Err(DraftError::InvalidCron);
                }
                Ok(WireSchedule::Cron {
                    expression: expr.to_owned(),
                    time_zone: tz,
                })
            }
        }
    }

    pub(crate) fn preview_schedule_text(&self, t: Theme) -> String {
        self.build_schedule(now_ms())
            .map(|s| s.display(t))
            .unwrap_or_else(|e| e.label(t).to_owned())
    }

    pub(crate) fn validate_for_create(&self, now_ms_val: i64) -> Result<Value, DraftError> {
        if self.name.chars().count() > MAX_NAME_CHARS {
            return Err(DraftError::NameTooLong);
        }
        if self.prompt.trim().is_empty() {
            return Err(DraftError::EmptyPrompt);
        }
        if self.prompt.chars().count() > MAX_PROMPT_CHARS {
            return Err(DraftError::PromptTooLong);
        }
        if self.agent_id.trim().is_empty() {
            return Err(DraftError::MissingAgent);
        }
        if !TIME_LIMIT_CHOICES.contains(&self.time_limit_minutes) {
            return Err(DraftError::InvalidTimeLimit);
        }
        if !KEPT_SESSION_CHOICES.contains(&self.kept_run_sessions) {
            return Err(DraftError::InvalidKeptSessions);
        }
        let schedule = self.build_schedule(now_ms_val)?;
        let scope = WireScope::from_perm(self.perm_level, self.web_access);
        let mut draft_obj = Map::new();
        draft_obj.insert("name".into(), json!(self.name.trim()));
        draft_obj.insert("prompt".into(), json!(self.prompt));
        draft_obj.insert("agentId".into(), json!(self.agent_id));
        draft_obj.insert("projectPath".into(), json!(self.project_path));
        if !self.read_roots.is_empty() {
            draft_obj.insert("readRoots".into(), json!(self.read_roots));
        }
        draft_obj.insert(
            "schedule".into(),
            serde_json::to_value(&schedule).unwrap_or(Value::Null),
        );
        draft_obj.insert(
            "scope".into(),
            serde_json::to_value(&scope).unwrap_or(Value::Null),
        );
        if let Some(pm) = &self.permission_mode {
            draft_obj.insert("permissionMode".into(), json!(pm));
        }
        if let Some(bot_id) = &self.bot_id {
            draft_obj.insert("botId".into(), json!(bot_id));
            if self.inherit_bot_agent {
                draft_obj.insert("inheritBotAgent".into(), json!(true));
            }
        }
        draft_obj.insert("allowSubsessions".into(), json!(self.allow_subsessions));
        if self.report_policy != "always" {
            draft_obj.insert("reportPolicy".into(), json!(self.report_policy));
        }
        draft_obj.insert("timeLimitMinutes".into(), json!(self.time_limit_minutes));
        draft_obj.insert("keptRunSessions".into(), json!(self.kept_run_sessions));
        Ok(json!({
            "action": "create",
            "draft": Value::Object(draft_obj)
        }))
    }

    /// Builds a minimal `changes` map against `orig`. Omitted/advanced host fields are never sent.
    pub(crate) fn build_diff_changes(
        &self,
        orig: &WireRoutine,
        now_ms_val: i64,
    ) -> Result<Option<Map<String, Value>>, DraftError> {
        if self.name.chars().count() > MAX_NAME_CHARS {
            return Err(DraftError::NameTooLong);
        }
        if self.prompt.trim().is_empty() {
            return Err(DraftError::EmptyPrompt);
        }
        if self.prompt.chars().count() > MAX_PROMPT_CHARS {
            return Err(DraftError::PromptTooLong);
        }
        if self.agent_id.trim().is_empty() {
            return Err(DraftError::MissingAgent);
        }
        if !TIME_LIMIT_CHOICES.contains(&self.time_limit_minutes) {
            return Err(DraftError::InvalidTimeLimit);
        }
        if !KEPT_SESSION_CHOICES.contains(&self.kept_run_sessions) {
            return Err(DraftError::InvalidKeptSessions);
        }

        let mut changes = Map::new();
        let trimmed_name = self.name.trim();
        if trimmed_name != orig.name {
            changes.insert("name".into(), json!(trimmed_name));
        }
        if self.prompt != orig.prompt {
            changes.insert("prompt".into(), json!(self.prompt));
        }
        if self.agent_id != orig.agent_id {
            changes.insert("agentId".into(), json!(self.agent_id));
        }
        if self.project_path != orig.project_path {
            changes.insert("projectPath".into(), json!(self.project_path));
        }
        let schedule = self.build_schedule(now_ms_val)?;
        if schedule != orig.schedule {
            changes.insert(
                "schedule".into(),
                serde_json::to_value(&schedule).unwrap_or(Value::Null),
            );
        }
        let scope = WireScope::from_perm(self.perm_level, self.web_access);
        if scope != orig.scope {
            changes.insert(
                "scope".into(),
                serde_json::to_value(&scope).unwrap_or(Value::Null),
            );
        }
        if self.allow_subsessions != orig.allow_subsessions {
            changes.insert("allowSubsessions".into(), json!(self.allow_subsessions));
        }
        if self.permission_mode != orig.permission_mode {
            changes.insert("permissionMode".into(), json!(self.permission_mode));
        }
        let orig_policy = orig.report_policy.as_deref().unwrap_or("always");
        if self.report_policy != orig_policy {
            changes.insert("reportPolicy".into(), json!(self.report_policy));
        }
        if self.read_roots != orig.read_roots {
            changes.insert("readRoots".into(), json!(self.read_roots));
        }
        if self.bot_id != orig.bot_id {
            changes.insert("botId".into(), json!(self.bot_id));
            let next_inherit = self.bot_id.is_some() && self.inherit_bot_agent;
            if next_inherit != orig.inherit_bot_agent {
                changes.insert("inheritBotAgent".into(), json!(next_inherit));
            }
        } else if orig.bot_id.is_some() && self.inherit_bot_agent != orig.inherit_bot_agent {
            changes.insert("inheritBotAgent".into(), json!(self.inherit_bot_agent));
        }
        if self.time_limit_minutes != orig.time_limit_minutes {
            changes.insert("timeLimitMinutes".into(), json!(self.time_limit_minutes));
        }
        if self.kept_run_sessions != orig.kept_run_sessions {
            changes.insert("keptRunSessions".into(), json!(self.kept_run_sessions));
        }
        Ok((!changes.is_empty()).then_some(changes))
    }

    pub(crate) fn is_dirty(&self, orig: &WireRoutine) -> bool {
        self.build_diff_changes(orig, now_ms())
            .map(|diff| diff.is_some())
            .unwrap_or(true)
    }
}

pub(crate) struct LiveInputs {
    pub(crate) search: Entity<InputState>,
    pub(crate) name: Entity<InputState>,
    pub(crate) prompt: Entity<TextareaState>,
    pub(crate) time: Entity<InputState>,
    pub(crate) once_date: Entity<InputState>,
    pub(crate) cron: Entity<InputState>,
    pub(crate) last_zh: Option<bool>,
    _subs: Vec<Subscription>,
}

#[derive(Clone, Debug)]
struct PendingList {
    id: usize,
    token: u32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct RoutineRunLink<'a> {
    pub(crate) routine_id: &'a str,
    pub(crate) run_id: &'a str,
    pub(crate) session_id: &'a str,
    pub(crate) archived: bool,
    pub(crate) mark_seen: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunSessionMessage {
    pub(crate) id: String,
    pub(crate) role: String,
    pub(crate) text: String,
    #[serde(default)]
    pub(crate) at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RunSessionSnapshot {
    pub(crate) routine_id: String,
    pub(crate) run_id: String,
    pub(crate) session_id: String,
    pub(crate) title: String,
    pub(crate) status: String,
    pub(crate) archived: bool,
    pub(crate) total_entries: usize,
    pub(crate) entries: Vec<RunSessionMessage>,
}

#[derive(Clone, Debug)]
struct PendingRunSession {
    id: usize,
    token: u32,
    routine_id: String,
    run_id: String,
    session_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunSessionPayload {
    routine_id: String,
    session_id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    total_entries: usize,
    #[serde(default)]
    entries: Vec<RunSessionMessage>,
}

#[derive(Clone, Debug)]
struct PendingRuns {
    id: usize,
    token: u32,
    routine_id: String,
    append: bool,
}

#[derive(Clone, Debug)]
enum MutationKind {
    Create,
    Update { routine_id: String },
    Toggle { routine_id: String },
    Delete { routine_id: String },
    RunNow { routine_id: String },
    CancelRun { routine_id: String },
    MarkSeen { routine_id: String },
    MarkAllSeen { routine_ids: Vec<String> },
}

impl MutationKind {
    fn target_id(&self) -> Option<&str> {
        match self {
            Self::Create | Self::MarkAllSeen { .. } => None,
            Self::Update { routine_id }
            | Self::Toggle { routine_id }
            | Self::Delete { routine_id }
            | Self::RunNow { routine_id }
            | Self::CancelRun { routine_id }
            | Self::MarkSeen { routine_id } => Some(routine_id.as_str()),
        }
    }
}

#[derive(Clone, Debug)]
struct PendingMutation {
    id: usize,
    token: u32,
    kind: MutationKind,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotPayload {
    routines: Vec<WireRoutine>,
    #[serde(default)]
    problem: Option<WireProblem>,
    #[serde(default)]
    time_zone: String,
    #[serde(default)]
    agents: Vec<WireAgent>,
    #[serde(default)]
    projects: Vec<WireProject>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunsPayload {
    routine_id: String,
    runs: Vec<WireRun>,
    older: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MutationPayload {
    #[serde(default)]
    routine: Option<WireRoutine>,
    #[serde(default)]
    routine_id: Option<String>,
    #[serde(default)]
    run: Option<WireRun>,
    #[serde(default)]
    refreshed: bool,
    #[serde(default)]
    refresh_error: Option<String>,
    #[serde(default)]
    routines: Option<Vec<WireRoutine>>,
    #[serde(default)]
    problem: Option<WireProblem>,
    #[serde(default)]
    time_zone: Option<String>,
    #[serde(default)]
    agents: Option<Vec<WireAgent>>,
    #[serde(default)]
    projects: Option<Vec<WireProject>>,
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "camelCase")]
enum PushEvent {
    Changed {
        routine: Box<WireRoutine>,
    },
    Removed {
        #[serde(rename = "routineId")]
        routine_id: String,
    },
    Run {
        run: Box<WireRun>,
    },
}

struct SchedulePreview {
    schedule: WireSchedule,
    minute: i64,
    result: Option<Result<Vec<i64>, &'static str>>,
}

#[derive(Default)]
pub(crate) struct State {
    preview: Option<SchedulePreview>,
    pub(crate) loaded: bool,
    pub(crate) dirty: bool,
    bound_row: Option<usize>,
    pub(crate) routines: Vec<WireRoutine>,
    pub(crate) problem: Option<WireProblem>,
    pub(crate) time_zone: String,
    pub(crate) agents: Vec<WireAgent>,
    pub(crate) projects: Vec<WireProject>,
    pub(crate) runs_by_id: HashMap<String, RunsCache>,
    pub(crate) load_error: Option<String>,
    pub(crate) action_error: Option<String>,
    pub(crate) refresh_error: Option<String>,
    pub(crate) validation_error: Option<DraftError>,
    pub(crate) view: LiveView,
    pub(crate) filter: Option<RoutineOwnerFilter>,
    pub(crate) bot_filter: Option<String>,
    pub(crate) show_examples: bool,
    pub(crate) editing_prompt: bool,
    pub(crate) draft: LiveDraft,
    pub(crate) confirm: Option<ConfirmAction>,
    pub(crate) expanded_failed_run_id: Option<String>,
    pub(crate) expanded_history_run_id: Option<String>,
    pub(crate) run_session_preview: Option<RunSessionSnapshot>,
    pub(crate) run_session_error: Option<String>,
    pub(crate) inputs: Option<LiveInputs>,
    syncing_inputs: bool,
    list_pending: Option<PendingList>,
    runs_pending: Option<PendingRuns>,
    run_session_pending: Option<PendingRunSession>,
    mutation_pending: Option<PendingMutation>,
}

#[derive(Default)]
struct ReceiveEffects {
    changed: bool,
    sync_inputs: bool,
    refresh_runs_for: Option<String>,
    reload_list: bool,
}

impl State {
    pub(crate) fn owner_filter(&self) -> RoutineOwnerFilter {
        self.filter.unwrap_or(RoutineOwnerFilter::All)
    }

    pub(crate) fn is_list_loading(&self) -> bool {
        self.list_pending.is_some()
    }

    pub(crate) fn is_mutating(&self) -> bool {
        self.mutation_pending.is_some()
    }

    pub(crate) fn is_run_session_loading(&self, run_id: &str) -> bool {
        self.run_session_pending
            .as_ref()
            .is_some_and(|p| p.run_id == run_id)
    }

    pub(crate) fn routine(&self, id: &str) -> Option<&WireRoutine> {
        self.routines.iter().find(|r| r.id == id)
    }

    pub(crate) fn agent_name<'a>(&'a self, agent_id: &'a str) -> &'a str {
        self.agents
            .iter()
            .find(|a| a.id == agent_id)
            .map(|a| a.name.as_str())
            .unwrap_or(agent_id)
    }

    pub(crate) fn default_agent_id(&self) -> String {
        self.agents
            .iter()
            .find(|a| matches!(a.state, Availability::Available | Availability::Unchecked))
            .or_else(|| self.agents.first())
            .map(|a| a.id.clone())
            .unwrap_or_default()
    }

    fn apply_snapshot(&mut self, snap: SnapshotPayload) {
        self.routines = snap.routines;
        self.problem = snap.problem;
        self.time_zone = snap.time_zone;
        self.agents = snap.agents;
        self.projects = snap.projects;
        self.loaded = true;
        self.dirty = false;
        self.load_error = None;
        self.refresh_error = None;
        self.runs_by_id
            .retain(|rid, _| self.routines.iter().any(|r| &r.id == rid));
    }

    fn upsert_routine(&mut self, routine: WireRoutine) {
        if let Some(slot) = self.routines.iter_mut().find(|r| r.id == routine.id) {
            *slot = routine;
        } else {
            self.routines.push(routine);
        }
    }

    fn apply_push(&mut self, value: Value) -> ReceiveEffects {
        let mut fx = ReceiveEffects::default();
        if !self.loaded && self.list_pending.is_none() {
            return fx;
        }
        let Ok(event) = serde_json::from_value::<PushEvent>(value) else {
            return fx;
        };
        match event {
            PushEvent::Changed { routine } => {
                let routine = *routine;
                let is_open_clean = match &self.view {
                    LiveView::Detail(id) if id == &routine.id => self
                        .routine(&routine.id)
                        .is_none_or(|prev| !self.draft.is_dirty(prev)),
                    _ => false,
                };
                if is_open_clean {
                    self.draft = LiveDraft::from_routine(&routine);
                    fx.sync_inputs = true;
                }
                self.upsert_routine(routine);
                fx.changed = true;
            }
            PushEvent::Removed { routine_id } => {
                self.routines.retain(|r| r.id != routine_id);
                self.runs_by_id.remove(&routine_id);
                if self.confirm.as_ref().is_some_and(|c| match c {
                    ConfirmAction::Delete { routine_id: id, .. }
                    | ConfirmAction::TrimKept { routine_id: id, .. } => id == &routine_id,
                }) {
                    self.confirm = None;
                }
                fx.changed = true;
            }
            PushEvent::Run { run } => {
                let run = *run;
                if let Some(r) = self.routines.iter_mut().find(|r| r.id == run.routine_id) {
                    if run.is_active() {
                        r.active_run = Some(run.clone());
                    } else {
                        if r.active_run.as_ref().is_some_and(|a| a.id == run.id) {
                            r.active_run = None;
                        }
                        r.last_run = Some(run.clone());
                    }
                }
                if let Some(cache) = self.runs_by_id.get_mut(&run.routine_id) {
                    if let Some(slot) = cache.runs.iter_mut().find(|x| x.id == run.id) {
                        *slot = run;
                    } else {
                        cache.runs.insert(0, run);
                    }
                }
                fx.changed = true;
            }
        }
        fx
    }

    fn apply_response(
        &mut self,
        id: usize,
        token: u32,
        active_row: usize,
        result: Result<Value, String>,
    ) -> ReceiveEffects {
        if token == 0 {
            if id != 0 {
                return ReceiveEffects::default();
            }
            return match result {
                Ok(v) => self.apply_push(v),
                Err(_) => ReceiveEffects::default(),
            };
        }

        // 1. Match list read request by (id, token).
        if let Some(pending) = self
            .list_pending
            .take_if(|p| p.token == token && p.id == id)
        {
            if pending.id != active_row {
                self.dirty = true;
                return ReceiveEffects {
                    changed: true,
                    reload_list: true,
                    ..Default::default()
                };
            }
            match result {
                Ok(value) => match serde_json::from_value::<SnapshotPayload>(value) {
                    Ok(snap) => {
                        let sync_detail = match &self.view {
                            LiveView::Detail(rid) => {
                                let clean = self
                                    .routine(rid)
                                    .is_none_or(|prev| !self.draft.is_dirty(prev));
                                clean.then(|| rid.clone())
                            }
                            _ => None,
                        };
                        self.apply_snapshot(snap);
                        self.bound_row = Some(active_row);
                        let mut sync_inputs = false;
                        if let Some(rid) = sync_detail
                            && let Some(r) = self.routine(&rid).cloned()
                        {
                            self.draft = LiveDraft::from_routine(&r);
                            sync_inputs = true;
                        }
                        if self.view == LiveView::NewDraft && self.draft.agent_id.is_empty() {
                            self.draft.agent_id = self.default_agent_id();
                        }
                        return ReceiveEffects {
                            changed: true,
                            sync_inputs,
                            ..Default::default()
                        };
                    }
                    Err(_) => {
                        self.load_error = Some("request_failed".into());
                        self.dirty = false;
                        return ReceiveEffects {
                            changed: true,
                            ..Default::default()
                        };
                    }
                },
                Err(code) => {
                    self.load_error = Some(code);
                    self.dirty = false;
                    return ReceiveEffects {
                        changed: true,
                        ..Default::default()
                    };
                }
            }
        }

        // 2. Match runs read request by (id, token).
        if let Some(pending) = self
            .runs_pending
            .take_if(|p| p.token == token && p.id == id)
        {
            let cache = self
                .runs_by_id
                .entry(pending.routine_id.clone())
                .or_default();
            cache.loading = false;
            if pending.id != active_row {
                return ReceiveEffects {
                    changed: true,
                    ..Default::default()
                };
            }
            match result {
                Ok(value) => match serde_json::from_value::<RunsPayload>(value) {
                    Ok(page) if page.routine_id == pending.routine_id => {
                        if pending.append {
                            for run in page.runs {
                                if !cache.runs.iter().any(|existing| existing.id == run.id) {
                                    cache.runs.push(run);
                                }
                            }
                        } else {
                            cache.runs = page.runs;
                        }
                        cache.older = page.older;
                        cache.loaded = true;
                        cache.error = None;
                    }
                    _ => {
                        cache.error = Some("request_failed".into());
                    }
                },
                Err(code) => {
                    cache.error = Some(code);
                }
            }
            return ReceiveEffects {
                changed: true,
                ..Default::default()
            };
        }

        // 2b. Match read-only run session history snapshot by (id, token).
        if let Some(pending) = self
            .run_session_pending
            .take_if(|p| p.token == token && p.id == id)
        {
            if pending.id != active_row {
                return ReceiveEffects {
                    changed: true,
                    ..Default::default()
                };
            }
            match result {
                Ok(value) => match serde_json::from_value::<RunSessionPayload>(value) {
                    Ok(snap)
                        if snap.routine_id == pending.routine_id
                            && snap.session_id == pending.session_id =>
                    {
                        self.run_session_error = None;
                        self.run_session_preview = Some(RunSessionSnapshot {
                            routine_id: snap.routine_id,
                            run_id: pending.run_id,
                            session_id: snap.session_id,
                            title: snap.title,
                            status: snap.status,
                            archived: snap.archived,
                            total_entries: snap.total_entries,
                            entries: snap.entries,
                        });
                    }
                    _ => {
                        self.run_session_error = Some("request_failed".into());
                    }
                },
                Err(code) => {
                    self.run_session_error = Some(code);
                }
            }
            return ReceiveEffects {
                changed: true,
                ..Default::default()
            };
        }

        // 3. Match mutation request by (id, token).
        let Some(pending) = self
            .mutation_pending
            .take_if(|p| p.token == token && p.id == id)
        else {
            return ReceiveEffects::default();
        };

        if pending.id != active_row {
            self.dirty = true;
            return ReceiveEffects {
                changed: true,
                reload_list: true,
                ..Default::default()
            };
        }

        let mut fx = ReceiveEffects {
            changed: true,
            ..Default::default()
        };
        match result {
            Ok(value) => match serde_json::from_value::<MutationPayload>(value) {
                Ok(payload) => {
                    if let Some(expected_id) = pending.kind.target_id() {
                        let owner_ok = payload.routine.as_ref().is_none_or(|r| r.id == expected_id)
                            && payload
                                .routine_id
                                .as_deref()
                                .is_none_or(|rid| rid == expected_id)
                            && payload
                                .run
                                .as_ref()
                                .is_none_or(|run| run.routine_id == expected_id);
                        if !owner_ok {
                            self.action_error = Some("request_failed".into());
                            self.confirm = None;
                            return fx;
                        }
                    }
                    self.action_error = None;
                    self.validation_error = None;
                    self.confirm = None;

                    if payload.refreshed
                        && let Some(routines) = payload.routines
                    {
                        self.apply_snapshot(SnapshotPayload {
                            routines,
                            problem: payload.problem,
                            time_zone: payload.time_zone.unwrap_or_else(|| self.time_zone.clone()),
                            agents: payload.agents.unwrap_or_else(|| self.agents.clone()),
                            projects: payload.projects.unwrap_or_else(|| self.projects.clone()),
                        });
                    } else {
                        // Mutation succeeded on host, but post-write refresh failed:
                        // apply the single authoritative item so user never double-submits,
                        // and explicitly surface refresh_error with a Retry/Refresh action.
                        if let Some(ref routine) = payload.routine {
                            self.upsert_routine(routine.clone());
                        }
                        if let MutationKind::Delete { routine_id } = &pending.kind {
                            self.routines.retain(|r| &r.id != routine_id);
                            self.runs_by_id.remove(routine_id);
                        }
                        if let MutationKind::MarkSeen { routine_id } = &pending.kind
                            && let Some(r) = self.routines.iter_mut().find(|r| &r.id == routine_id)
                        {
                            r.unseen = WireUnseen::default();
                        }
                        if let MutationKind::MarkAllSeen { routine_ids } = &pending.kind {
                            for r in &mut self.routines {
                                if routine_ids.iter().any(|id| id == &r.id) {
                                    r.unseen = WireUnseen::default();
                                }
                            }
                        }
                        if let Some(ref run) = payload.run
                            && let Some(r) =
                                self.routines.iter_mut().find(|r| r.id == run.routine_id)
                        {
                            if run.is_active() {
                                r.active_run = Some(run.clone());
                            } else {
                                r.last_run = Some(run.clone());
                            }
                        }
                        if !payload.refreshed {
                            self.refresh_error = Some(
                                payload
                                    .refresh_error
                                    .unwrap_or_else(|| "request_failed".into()),
                            );
                        }
                    }

                    match pending.kind {
                        MutationKind::Create => {
                            if self.view == LiveView::NewDraft
                                && let Some(created) = payload.routine
                            {
                                self.draft = LiveDraft::from_routine(&created);
                                self.editing_prompt = false;
                                self.view = LiveView::Detail(created.id.clone());
                                fx.sync_inputs = true;
                                fx.refresh_runs_for = Some(created.id);
                            }
                        }
                        MutationKind::Update { routine_id } => {
                            if self.view == LiveView::Detail(routine_id.clone())
                                && let Some(updated) = payload
                                    .routine
                                    .or_else(|| self.routine(&routine_id).cloned())
                            {
                                self.draft = LiveDraft::from_routine(&updated);
                                self.editing_prompt = false;
                                fx.sync_inputs = true;
                            }
                        }
                        MutationKind::Toggle { .. }
                        | MutationKind::MarkSeen { .. }
                        | MutationKind::MarkAllSeen { .. } => {}
                        MutationKind::Delete { routine_id } => {
                            if self.view == LiveView::Detail(routine_id) {
                                self.view = LiveView::List;
                            }
                        }
                        MutationKind::RunNow { routine_id }
                        | MutationKind::CancelRun { routine_id } => {
                            if self.view == LiveView::Detail(routine_id.clone()) {
                                fx.refresh_runs_for = Some(routine_id);
                            }
                        }
                    }
                }
                Err(_) => {
                    self.action_error = Some("request_failed".into());
                }
            },
            Err(code) => {
                self.action_error = Some(code);
                self.confirm = None;
            }
        }
        fx
    }
}

impl Workbench {
    pub(crate) fn receive_routines(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active = self.active;
        let fx = self.live_routines.apply_response(id, token, active, result);
        if fx.sync_inputs {
            self.sync_live_routine_inputs(window, cx);
        }
        if let Some(rid) = fx.refresh_runs_for {
            self.request_live_routine_runs(&rid, None, cx);
        }
        if fx.reload_list && matches!(self.page, crate::Page::Routines | crate::Page::Bots) {
            self.ensure_live_routines_loaded(cx);
        }
        if fx.changed {
            cx.notify();
        }
    }

    pub(crate) fn ensure_live_routine_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        if self.live_routines.inputs.is_none() {
            let search = cx.new(|cx| InputState::new(window, cx));
            let name = cx.new(|cx| InputState::new(window, cx));
            let prompt = cx.new(|cx| TextareaState::new(window, cx));
            let time = cx.new(|cx| InputState::new(window, cx));
            let once_date = cx.new(|cx| InputState::new(window, cx));
            let cron = cx.new(|cx| InputState::new(window, cx));

            let mut subs = Vec::with_capacity(6);
            subs.push(cx.subscribe(&search, |_, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            }));
            subs.push(cx.subscribe(&name, |this, entity, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) && !this.live_routines.syncing_inputs {
                    this.live_routines.draft.name = entity.read(cx).value().to_string();
                    this.live_routines.validation_error = None;
                    cx.notify();
                }
            }));
            subs.push(cx.subscribe(&prompt, |this, entity, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) && !this.live_routines.syncing_inputs {
                    this.live_routines.draft.prompt = entity.read(cx).value().to_string();
                    this.live_routines.validation_error = None;
                    cx.notify();
                }
            }));
            subs.push(cx.subscribe(&time, |this, entity, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) && !this.live_routines.syncing_inputs {
                    this.live_routines.draft.time = entity.read(cx).value().trim().to_string();
                    this.live_routines.validation_error = None;
                    cx.notify();
                }
            }));
            subs.push(
                cx.subscribe(&once_date, |this, entity, ev: &InputEvent, cx| {
                    if matches!(ev, InputEvent::Change) && !this.live_routines.syncing_inputs {
                        this.live_routines.draft.once_date =
                            entity.read(cx).value().trim().to_string();
                        this.live_routines.validation_error = None;
                        cx.notify();
                    }
                }),
            );
            subs.push(cx.subscribe(&cron, |this, entity, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) && !this.live_routines.syncing_inputs {
                    this.live_routines.draft.cron_expr = entity.read(cx).value().to_string();
                    this.live_routines.validation_error = None;
                    cx.notify();
                }
            }));

            self.live_routines.inputs = Some(LiveInputs {
                search,
                name,
                prompt,
                time,
                once_date,
                cron,
                last_zh: None,
                _subs: subs,
            });
            self.sync_live_routine_inputs(window, cx);
        }

        if let Some(inputs) = &mut self.live_routines.inputs
            && inputs.last_zh != Some(t.zh)
        {
            inputs.last_zh = Some(t.zh);
            let search = inputs.search.clone();
            let name = inputs.name.clone();
            let prompt = inputs.prompt.clone();
            let time = inputs.time.clone();
            let once_date = inputs.once_date.clone();
            let cron = inputs.cron.clone();
            search.update(cx, |s, cx| {
                s.set_placeholder(t.tr("Search routines", "搜索定时任务"), window, cx);
            });
            name.update(cx, |s, cx| {
                s.set_placeholder(t.tr("Untitled routine", "未命名定时任务"), window, cx);
            });
            prompt.update(cx, |s, cx| {
                s.set_placeholder(
                    t.tr(
                        "What should the agent do each time?",
                        "每次运行时，智能体要做什么？",
                    ),
                    window,
                    cx,
                );
            });
            time.update(cx, |s, cx| s.set_placeholder("09:00", window, cx));
            once_date.update(cx, |s, cx| s.set_placeholder("YYYY-MM-DD", window, cx));
            cron.update(cx, |s, cx| s.set_placeholder("0 9 * * 1-5", window, cx));
        }
    }

    pub(crate) fn sync_live_routine_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(inputs) = &self.live_routines.inputs else {
            return;
        };
        let name = inputs.name.clone();
        let prompt = inputs.prompt.clone();
        let time = inputs.time.clone();
        let once_date = inputs.once_date.clone();
        let cron = inputs.cron.clone();

        let draft = self.live_routines.draft.clone();
        self.live_routines.syncing_inputs = true;
        name.update(cx, |s, cx| s.set_value(draft.name, window, cx));
        prompt.update(cx, |s, cx| s.set_value(draft.prompt, window, cx));
        time.update(cx, |s, cx| s.set_value(draft.time, window, cx));
        once_date.update(cx, |s, cx| s.set_value(draft.once_date, window, cx));
        cron.update(cx, |s, cx| s.set_value(draft.cron_expr, window, cx));
        self.live_routines.syncing_inputs = false;
    }

    /// Idempotent initial/dirty load triggered from the Routines live render path.
    pub(crate) fn ensure_live_routines_loaded(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let active = self.active;
        if let Some(pending) = &self.live_routines.list_pending {
            if pending.id == active {
                return;
            }
            // Active row changed while an older list request was in flight; supersede it.
            self.live_routines.list_pending = None;
        }
        let row_changed = self.live_routines.bound_row != Some(active);
        if row_changed {
            self.live_routines.run_session_pending = None;
            self.live_routines.run_session_preview = None;
            self.live_routines.run_session_error = None;
            self.live_routines.expanded_history_run_id = None;
        }
        if !self.live_routines.dirty
            && (self.live_routines.load_error.is_some()
                || (!row_changed && self.live_routines.loaded))
        {
            return;
        }
        self.request_live_routines_list(cx);
    }

    pub(crate) fn request_live_routines_list(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service("routines", id, json!({ "action": "list" }), cx) {
            self.live_routines.list_pending = Some(PendingList { id, token });
            self.live_routines.dirty = false;
            self.live_routines.load_error = None;
            cx.notify();
        }
    }

    pub(crate) fn ensure_live_routine_runs_loaded(
        &mut self,
        routine_id: &str,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if self
            .live_routines
            .runs_pending
            .as_ref()
            .is_some_and(|p| p.routine_id == routine_id)
        {
            return;
        }
        if let Some(cache) = self.live_routines.runs_by_id.get(routine_id)
            && (cache.loaded || cache.loading || cache.error.is_some())
        {
            return;
        }
        self.request_live_routine_runs(routine_id, None, cx);
    }

    pub(crate) fn request_live_routine_runs(
        &mut self,
        routine_id: &str,
        before: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let mut payload = Map::new();
        payload.insert("action".into(), json!("runs"));
        payload.insert("routineId".into(), json!(routine_id));
        if let Some(cursor) = before {
            payload.insert("before".into(), json!(cursor));
        }
        let id = self.active;
        if let Some(token) = self.send_service("routines", id, Value::Object(payload), cx) {
            let cache = self
                .live_routines
                .runs_by_id
                .entry(routine_id.to_owned())
                .or_default();
            cache.loading = true;
            cache.error = None;
            self.live_routines.runs_pending = Some(PendingRuns {
                id,
                token,
                routine_id: routine_id.to_owned(),
                append: before.is_some(),
            });
            cx.notify();
        }
    }

    fn send_live_routine_mutation(
        &mut self,
        kind: MutationKind,
        payload: Value,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_routines.is_mutating() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service("routines", id, payload, cx) {
            self.live_routines.action_error = None;
            self.live_routines.mutation_pending = Some(PendingMutation { id, token, kind });
            cx.notify();
        }
    }

    pub(crate) fn live_routines_history_detail_id(&self) -> Option<&str> {
        match &self.live_routines.view {
            LiveView::Detail(id) => {
                let trimmed = id.trim();
                (!trimmed.is_empty()).then_some(trimmed)
            }
            LiveView::List | LiveView::NewDraft => None,
        }
    }

    pub(crate) fn live_routines_history_title(&self, routine_id: &str) -> Option<&str> {
        self.live_routines
            .routine(routine_id)
            .map(|r| r.name.trim())
            .filter(|s| !s.is_empty())
    }

    pub(crate) fn live_routines_history_status(
        &self,
        routine_id: &str,
    ) -> crate::actions::DetailStatus {
        if self.live_routines.loaded {
            if self.live_routines.routine(routine_id).is_some() {
                crate::actions::DetailStatus::Available
            } else {
                crate::actions::DetailStatus::Missing
            }
        } else {
            crate::actions::DetailStatus::Unloaded
        }
    }

    pub(crate) fn live_routines_has_unsaved_draft(&self, target_id: Option<&str>) -> bool {
        match &self.live_routines.view {
            LiveView::List => false,
            LiveView::NewDraft => {
                !self.live_routines.draft.name.trim().is_empty()
                    || !self.live_routines.draft.prompt.trim().is_empty()
            }
            LiveView::Detail(cur_id) if target_id == Some(cur_id.as_str()) => false,
            LiveView::Detail(cur_id) => self
                .live_routines
                .routine(cur_id)
                .is_some_and(|orig| self.live_routines.draft.is_dirty(orig)),
        }
    }

    pub(crate) fn restore_live_routine_detail(
        &mut self,
        target_id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.services_ready() {
            self.ensure_live_routines_loaded(cx);
        }
        match target_id.map(str::trim).filter(|id| !id.is_empty()) {
            Some(routine_id) => {
                if matches!(&self.live_routines.view, LiveView::Detail(cur) if cur == routine_id) {
                    return;
                }
                if let Some(routine) = self.live_routines.routine(routine_id).cloned() {
                    self.live_routines.draft = LiveDraft::from_routine(&routine);
                    self.live_routines.view = LiveView::Detail(routine.id.clone());
                    self.live_routines.editing_prompt = false;
                    self.live_routines.confirm = None;
                    self.live_routines.action_error = None;
                    self.live_routines.validation_error = None;
                    self.ensure_live_routine_inputs(window, cx);
                    self.sync_live_routine_inputs(window, cx);
                    if self.services_ready() {
                        self.request_live_routine_runs(&routine.id, None, cx);
                    }
                } else {
                    self.live_routines.view = LiveView::List;
                    self.live_routines.confirm = None;
                    self.live_routines.action_error = None;
                    self.live_routines.validation_error = None;
                    if !self.services_ready() {
                        self.notice(
                            self.theme
                                .tr("Local host is disconnected.", "本机主机已断开连接。"),
                            cx,
                        );
                    }
                }
            }
            None => {
                if self.live_routines.view != LiveView::List {
                    self.live_routines.view = LiveView::List;
                    self.live_routines.confirm = None;
                    self.live_routines.action_error = None;
                    self.live_routines.validation_error = None;
                }
            }
        }
    }

    pub(crate) fn open_live_routine_detail(
        &mut self,
        routine_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(routine) = self.live_routines.routine(routine_id).cloned() else {
            return;
        };
        self.record_live_detail_transition(
            Page::Routines,
            crate::actions::SubPage::Root,
            Some(crate::actions::DetailTarget::Routine(routine.id.clone())),
        );
        let has_unseen = routine.unseen.total() > 0;
        self.live_routines.draft = LiveDraft::from_routine(&routine);
        self.live_routines.view = LiveView::Detail(routine.id.clone());
        self.live_routines.editing_prompt = false;
        self.live_routines.confirm = None;
        self.live_routines.expanded_failed_run_id = None;
        self.live_routines.expanded_history_run_id = None;
        self.live_routines.run_session_preview = None;
        self.live_routines.run_session_error = None;
        self.live_routines.action_error = None;
        self.live_routines.validation_error = None;
        self.ensure_live_routine_inputs(window, cx);
        self.sync_live_routine_inputs(window, cx);
        self.request_live_routine_runs(&routine.id, None, cx);
        if has_unseen {
            self.mark_live_routine_seen(&routine.id, cx);
        }
        cx.notify();
    }

    pub(crate) fn start_live_new_routine_draft(
        &mut self,
        duplicate_from: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        let mut draft = if let Some(src_id) = duplicate_from
            && let Some(src) = self.live_routines.routine(src_id)
        {
            let mut copy = LiveDraft::from_routine(src);
            copy.name = if t.zh {
                format!("{}（副本）", copy.name)
            } else {
                format!("{} (Copy)", copy.name)
            };
            copy.every_from = None;
            copy
        } else {
            let mut draft = LiveDraft {
                agent_id: self.live_routines.default_agent_id(),
                ..LiveDraft::default()
            };
            if let Some(bot_id) = self.live_routines.bot_filter.clone() {
                draft.bot_id = Some(bot_id.clone());
                draft.inherit_bot_agent = true;
                if let Some(bot) = self.live_bots.bots.iter().find(|b| b.id == bot_id) {
                    if !bot.agent_id.trim().is_empty() {
                        draft.agent_id = bot.agent_id.clone();
                    }
                    if let Some(limit) = bot.limits.time_limit_minutes {
                        let capped = limit.min(60) as u32;
                        if TIME_LIMIT_CHOICES.contains(&capped) {
                            draft.time_limit_minutes = capped;
                        }
                    }
                }
            }
            draft
        };
        if draft.agent_id.is_empty() {
            draft.agent_id = self.live_routines.default_agent_id();
        }
        self.live_routines.draft = draft;
        self.live_routines.view = LiveView::NewDraft;
        self.live_routines.editing_prompt = true;
        self.live_routines.confirm = None;
        self.live_routines.action_error = None;
        self.live_routines.validation_error = None;
        self.ensure_live_routine_inputs(window, cx);
        self.sync_live_routine_inputs(window, cx);
        cx.notify();
    }

    pub(crate) fn open_new_routine_for_project(
        &mut self,
        project_path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate(Page::Routines, window, cx);
        if self.live.is_some() {
            self.live_routines.bot_filter = None;
            self.start_live_new_routine_draft(None, window, cx);
            self.live_routines.draft.project_path = Some(project_path);
            self.sync_live_routine_inputs(window, cx);
        } else {
            self.start_new_routine_draft(None, window, cx);
            self.catalog.new_routine_draft.project = Some(project_path);
        }
        cx.notify();
    }

    pub(crate) fn start_live_routine_from_example(
        &mut self,
        example: &RoutineExample,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let agent_id = self.live_routines.default_agent_id();
        let project_path = self.live_routines.projects.first().map(|p| p.path.clone());
        self.live_routines.draft =
            LiveDraft::from_example(example, self.theme, agent_id, project_path);
        self.live_routines.view = LiveView::NewDraft;
        self.live_routines.editing_prompt = true;
        self.live_routines.confirm = None;
        self.live_routines.action_error = None;
        self.live_routines.validation_error = None;
        self.ensure_live_routine_inputs(window, cx);
        self.sync_live_routine_inputs(window, cx);
        cx.notify();
    }

    fn can_save_routine_folders(&mut self, cx: &mut Context<Self>) -> bool {
        if self.native_host() && !self.live_routines.draft.read_roots.is_empty() {
            self.live_routines.validation_error = Some(DraftError::UnsupportedReadRoots);
            cx.notify();
            return false;
        }
        true
    }

    pub(crate) fn submit_live_create_routine(&mut self, cx: &mut Context<Self>) {
        if !self.can_save_routine_folders(cx) {
            return;
        }
        match self.live_routines.draft.validate_for_create(now_ms()) {
            Ok(payload) => {
                self.live_routines.validation_error = None;
                self.send_live_routine_mutation(MutationKind::Create, payload, cx);
            }
            Err(err) => {
                self.live_routines.validation_error = Some(err);
                cx.notify();
            }
        }
    }

    pub(crate) fn submit_live_update_routine(
        &mut self,
        routine_id: &str,
        confirmed_trim: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(orig) = self.live_routines.routine(routine_id).cloned() else {
            return;
        };
        if !self.can_save_routine_folders(cx) {
            return;
        }
        let kept = self.live_routines.draft.kept_run_sessions;
        if !confirmed_trim && kept < orig.kept_run_sessions && (kept as usize) < orig.sessions {
            self.live_routines.confirm = Some(ConfirmAction::TrimKept {
                routine_id: orig.id,
                kept,
                removing: orig.sessions.saturating_sub(kept as usize),
            });
            cx.notify();
            return;
        }
        match self.live_routines.draft.build_diff_changes(&orig, now_ms()) {
            Ok(Some(changes)) => {
                self.live_routines.validation_error = None;
                self.send_live_routine_mutation(
                    MutationKind::Update {
                        routine_id: routine_id.to_owned(),
                    },
                    json!({
                        "action": "update",
                        "routineId": routine_id,
                        "changes": changes,
                    }),
                    cx,
                );
            }
            Ok(None) => {
                self.live_routines.validation_error = None;
                self.live_routines.confirm = None;
                cx.notify();
            }
            Err(err) => {
                self.live_routines.validation_error = Some(err);
                cx.notify();
            }
        }
    }

    pub(crate) fn toggle_live_routine(
        &mut self,
        routine_id: &str,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        self.send_live_routine_mutation(
            MutationKind::Toggle {
                routine_id: routine_id.to_owned(),
            },
            json!({
                "action": "toggle",
                "routineId": routine_id,
                "enabled": enabled,
            }),
            cx,
        );
    }

    /// Upstream runs a routine immediately without an extra confirmation dialog.
    pub(crate) fn run_live_routine_now(&mut self, routine_id: &str, cx: &mut Context<Self>) {
        if self.live_routines.routine(routine_id).is_none() {
            return;
        }
        self.live_routines.confirm = None;
        self.send_live_routine_mutation(
            MutationKind::RunNow {
                routine_id: routine_id.to_owned(),
            },
            json!({
                "action": "runNow",
                "routineId": routine_id,
            }),
            cx,
        );
    }

    /// Opens a native folder picker to add extra read-only folders (`readRoots`) to the draft.
    pub(crate) fn prompt_add_live_routine_read_root(&mut self, cx: &mut Context<Self>) {
        if self.native_host() {
            return;
        }
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let result = rx.await;
            _ = this.update(cx, |this, cx| match result {
                Ok(Ok(Some(paths))) => {
                    for path in paths {
                        let s = path.to_string_lossy().trim().to_owned();
                        if s.is_empty()
                            || this.live_routines.draft.read_roots.len() >= MAX_READ_ROOTS
                        {
                            continue;
                        }
                        if !this.live_routines.draft.read_roots.contains(&s) {
                            this.live_routines.draft.read_roots.push(s);
                        }
                    }
                    cx.notify();
                }
                Ok(Ok(None)) => {}
                Ok(Err(_)) | Err(_) => {
                    this.notice(
                        this.theme.tr(
                            "Could not open the folder picker.",
                            "无法打开文件夹选择器。",
                        ),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    pub(crate) fn prompt_live_delete_routine(&mut self, routine_id: &str, cx: &mut Context<Self>) {
        let Some(r) = self.live_routines.routine(routine_id).cloned() else {
            return;
        };
        self.live_routines.confirm = Some(ConfirmAction::Delete {
            routine_id: r.id,
            name: r.name,
            sessions: r.sessions,
        });
        cx.notify();
    }

    pub(crate) fn confirm_live_delete_routine(&mut self, routine_id: &str, cx: &mut Context<Self>) {
        self.send_live_routine_mutation(
            MutationKind::Delete {
                routine_id: routine_id.to_owned(),
            },
            json!({
                "action": "delete",
                "routineId": routine_id,
                "confirmed": true,
            }),
            cx,
        );
    }

    pub(crate) fn cancel_live_routine_run(
        &mut self,
        routine_id: &str,
        run_id: &str,
        cx: &mut Context<Self>,
    ) {
        self.send_live_routine_mutation(
            MutationKind::CancelRun {
                routine_id: routine_id.to_owned(),
            },
            json!({
                "action": "cancelRun",
                "routineId": routine_id,
                "runId": run_id,
            }),
            cx,
        );
    }

    pub(crate) fn mark_live_routine_seen(&mut self, routine_id: &str, cx: &mut Context<Self>) {
        self.send_live_routine_mutation(
            MutationKind::MarkSeen {
                routine_id: routine_id.to_owned(),
            },
            json!({
                "action": "markSeen",
                "routineId": routine_id,
            }),
            cx,
        );
    }

    pub(crate) fn mark_all_live_routines_seen(&mut self, cx: &mut Context<Self>) {
        let routine_ids: Vec<String> = self
            .live_routines
            .routines
            .iter()
            .filter(|r| r.unseen.total() > 0)
            .map(|r| r.id.clone())
            .collect();
        if routine_ids.is_empty() {
            return;
        }
        self.send_live_routine_mutation(
            MutationKind::MarkAllSeen {
                routine_ids: routine_ids.clone(),
            },
            json!({
                "action": "markAllSeen",
                "routineIds": routine_ids,
            }),
            cx,
        );
    }

    /// Opens a routine run's session by ID without requiring it to be preloaded in the sidebar.
    /// Archived sessions stay archived and open inline in read-only history mode (matching upstream).
    pub(crate) fn open_live_routine_linked_session(
        &mut self,
        link: RoutineRunLink<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_archived = link.archived
            || self
                .sessions
                .iter()
                .any(|s| s.archived && s.live.session_key() == Some(link.session_id));
        if link.mark_seen
            && self
                .live_routines
                .routine(link.routine_id)
                .is_some_and(|r| r.unseen.total() > 0)
        {
            self.mark_live_routine_seen(link.routine_id, cx);
        }
        if is_archived {
            if !matches!(&self.live_routines.view, LiveView::Detail(cur) if cur == link.routine_id)
            {
                self.open_live_routine_detail(link.routine_id, window, cx);
            }
            self.toggle_live_routine_run_history(
                link.routine_id.to_owned(),
                link.run_id.to_owned(),
                link.session_id.to_owned(),
                true,
                cx,
            );
            return;
        }
        if !self.open_linked_session(link.session_id, window, cx) {
            self.notice(
                self.theme.tr(
                    "Could not open this routine run session.",
                    "无法打开该定时任务运行会话。",
                ),
                cx,
            );
        }
    }

    pub(crate) fn toggle_live_routine_run_history(
        &mut self,
        routine_id: String,
        run_id: String,
        session_id: String,
        force_open: bool,
        cx: &mut Context<Self>,
    ) {
        if !force_open
            && self.live_routines.expanded_history_run_id.as_deref() == Some(run_id.as_str())
        {
            self.live_routines.expanded_history_run_id = None;
            cx.notify();
            return;
        }
        self.live_routines.expanded_history_run_id = Some(run_id.clone());
        let already_loaded = self
            .live_routines
            .run_session_preview
            .as_ref()
            .is_some_and(|s| s.run_id == run_id && s.session_id == session_id);
        if already_loaded || self.live.is_none() || !self.services_ready() {
            cx.notify();
            return;
        }
        let id = self.active;
        let payload = json!({
            "action": "readRunSession",
            "routineId": routine_id,
            "sessionId": session_id,
        });
        if let Some(token) = self.send_service("routines", id, payload, cx) {
            self.live_routines.run_session_error = None;
            self.live_routines.run_session_pending = Some(PendingRunSession {
                id,
                token,
                routine_id,
                run_id,
                session_id,
            });
            cx.notify();
        }
    }

    pub(crate) fn live_bot_display_name(&self, bot_id: &str) -> String {
        if let Some(bot) = self.live_bots.bots.iter().find(|b| b.id == bot_id) {
            let name = bot.name.trim();
            if !name.is_empty() {
                return name.to_owned();
            }
            let handle = bot.handle.trim();
            if !handle.is_empty() {
                return format!("@{handle}");
            }
        }
        bot_id.to_owned()
    }

    /// Opens the Routines catalog filtered to a specific Bot's routines.
    pub(crate) fn open_live_routines_for_bot(
        &mut self,
        bot_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trimmed = bot_id.trim().to_owned();
        self.live_routines.view = LiveView::List;
        self.live_routines.confirm = None;
        self.live_routines.action_error = None;
        self.live_routines.validation_error = None;
        self.live_routines.expanded_failed_run_id = None;
        if trimmed.is_empty() {
            self.live_routines.filter = Some(RoutineOwnerFilter::All);
            self.live_routines.bot_filter = None;
        } else {
            self.live_routines.filter = Some(RoutineOwnerFilter::Bot);
            self.live_routines.bot_filter = Some(trimmed);
        }
        self.navigate(Page::Routines, window, cx);
        self.ensure_live_routine_inputs(window, cx);
        self.ensure_live_routines_loaded(cx);
        self.ensure_live_bots_list(cx);
        cx.notify();
    }

    /// Opens the Routines catalog directly in the new-routine editor prefilled for a Bot.
    pub(crate) fn open_live_new_routine_for_bot(
        &mut self,
        bot_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trimmed = bot_id.trim().to_owned();
        self.navigate(Page::Routines, window, cx);
        self.ensure_live_routine_inputs(window, cx);
        self.ensure_live_routines_loaded(cx);
        self.ensure_live_bots_list(cx);
        let mut draft = LiveDraft {
            agent_id: self.live_routines.default_agent_id(),
            ..LiveDraft::default()
        };
        if !trimmed.is_empty() {
            self.live_routines.filter = Some(RoutineOwnerFilter::Bot);
            self.live_routines.bot_filter = Some(trimmed.clone());
            draft.bot_id = Some(trimmed.clone());
            draft.inherit_bot_agent = true;
            if let Some(bot) = self.live_bots.bots.iter().find(|b| b.id == trimmed) {
                if !bot.agent_id.trim().is_empty() {
                    draft.agent_id = bot.agent_id.clone();
                }
                if let Some(limit) = bot.limits.time_limit_minutes {
                    let capped = limit.min(60) as u32;
                    if TIME_LIMIT_CHOICES.contains(&capped) {
                        draft.time_limit_minutes = capped;
                    }
                }
            }
        }
        if draft.agent_id.is_empty() {
            draft.agent_id = self.live_routines.default_agent_id();
        }
        self.live_routines.draft = draft;
        self.live_routines.view = LiveView::NewDraft;
        self.live_routines.editing_prompt = true;
        self.live_routines.confirm = None;
        self.live_routines.action_error = None;
        self.live_routines.validation_error = None;
        self.live_routines.expanded_failed_run_id = None;
        self.live_routines.expanded_history_run_id = None;
        self.sync_live_routine_inputs(window, cx);
        cx.notify();
    }
}

// ---------------------------------------------------------------------------
// Formatting & validation helpers
// ---------------------------------------------------------------------------

pub(crate) fn now_ms() -> i64 {
    let nanos = OffsetDateTime::now_utc().unix_timestamp_nanos();
    (nanos / 1_000_000) as i64
}

pub(crate) fn local_datetime(ms: i64) -> OffsetDateTime {
    let instant = OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
        .unwrap_or(OffsetDateTime::UNIX_EPOCH);
    let offset = UtcOffset::local_offset_at(instant).unwrap_or(UtcOffset::UTC);
    instant.to_offset(offset)
}

pub(crate) fn format_timestamp_short(ms: i64, t: Theme) -> String {
    let dt = local_datetime(ms);
    let now = local_datetime(now_ms());
    if dt.date() == now.date() {
        format!("{:02}:{:02}", dt.hour(), dt.minute())
    } else if t.zh {
        format!(
            "{}月{}日 {:02}:{:02}",
            dt.month() as u8,
            dt.day(),
            dt.hour(),
            dt.minute()
        )
    } else {
        format!(
            "{:02}-{:02} {:02}:{:02}",
            dt.month() as u8,
            dt.day(),
            dt.hour(),
            dt.minute()
        )
    }
}

pub(crate) fn format_duration_ms(ms: u64, t: Theme) -> String {
    let secs = ms / 1000;
    if secs < 60 {
        if t.zh {
            format!("{secs} 秒")
        } else {
            format!("{secs}s")
        }
    } else {
        let mins = secs / 60;
        let rem = secs % 60;
        if t.zh {
            format!("{mins} 分 {rem} 秒")
        } else {
            format!("{mins}m {rem}s")
        }
    }
}

pub(crate) fn format_every_minutes(minutes: u32, t: Theme) -> String {
    if minutes.is_multiple_of(60) {
        let hours = minutes / 60;
        if t.zh {
            format!("{hours} 小时")
        } else {
            format!("{hours}h")
        }
    } else if t.zh {
        format!("{minutes} 分钟")
    } else {
        format!("{minutes}m")
    }
}

pub(crate) fn safe_error_label(code: &str, t: Theme) -> &'static str {
    match code {
        "session_busy" => t.tr("This routine already has an active run.", "该定时任务正在运行中。"),
        "not_found" => t.tr("This routine or run could not be found.", "未找到对应的定时任务或运行记录。"),
        "agent_unavailable" => t.tr(
            "The selected agent is unavailable. Choose another agent.",
            "所选智能体当前不可用，请更换智能体。",
        ),
        "project_unavailable" | "invalid_path" => t.tr(
            "The selected project is unavailable in this workspace.",
            "所选项目在当前工作区中不可用。",
        ),
        "invalid_request" => t.tr(
            "Check the required fields and schedule (one-off times must be in the future; cron runs at least 5 minutes apart).",
            "请检查必填项和计划设置（单次时间需晚于当前，Cron 间隔不少于 5 分钟）。",
        ),
        "operation_restricted" => {
            t.tr("This operation is restricted in the current session.", "当前会话不允许执行此操作。")
        }
        _ => t.tr("The routines request failed. Try again.", "定时任务请求失败，请重试。"),
    }
}

fn split_once_at(at: &str) -> (&str, &str) {
    at.split_once('T').unwrap_or((at, "09:00"))
}

fn parse_clock(raw: &str) -> Result<(u8, u8), DraftError> {
    let Some((hs, ms)) = raw.split_once(':') else {
        return Err(DraftError::InvalidTime);
    };
    if hs.len() != 2 || ms.len() != 2 {
        return Err(DraftError::InvalidTime);
    }
    let h: u8 = hs.parse().map_err(|_| DraftError::InvalidTime)?;
    let m: u8 = ms.parse().map_err(|_| DraftError::InvalidTime)?;
    if h > 23 || m > 59 {
        return Err(DraftError::InvalidTime);
    }
    Ok((h, m))
}

fn validate_clock(raw: &str) -> Result<(), DraftError> {
    parse_clock(raw.trim()).map(|_| ())
}

fn parse_ymd(raw: &str) -> Result<Date, DraftError> {
    let mut parts = raw.split('-');
    let (Some(ys), Some(ms), Some(ds), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(DraftError::InvalidDate);
    };
    if ys.len() != 4 || ms.len() != 2 || ds.len() != 2 {
        return Err(DraftError::InvalidDate);
    }
    let y: i32 = ys.parse().map_err(|_| DraftError::InvalidDate)?;
    let m: u8 = ms.parse().map_err(|_| DraftError::InvalidDate)?;
    let d: u8 = ds.parse().map_err(|_| DraftError::InvalidDate)?;
    let month = Month::try_from(m).map_err(|_| DraftError::InvalidDate)?;
    Date::from_calendar_date(y, month, d).map_err(|_| DraftError::InvalidDate)
}

fn today_local_at_ms(now_ms_val: i64, hour: u8, minute: u8) -> i64 {
    let local = local_datetime(now_ms_val);
    let offset = local.offset();
    let Ok(time) = Time::from_hms(hour, minute, 0) else {
        return now_ms_val;
    };
    let dt = PrimitiveDateTime::new(local.date(), time).assume_offset(offset);
    (dt.unix_timestamp_nanos() / 1_000_000) as i64
}

fn looks_like_cron(expr: &str) -> bool {
    if expr.is_empty() || expr.len() > 200 {
        return false;
    }
    let lower = expr.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "@yearly" | "@annually" | "@monthly" | "@weekly" | "@daily" | "@midnight" | "@hourly"
    ) {
        return true;
    }
    if expr.starts_with('@') {
        return false;
    }
    expr.split_whitespace().count() == 5
}

pub(crate) fn cron_field_tokens(expr: &str) -> Option<Vec<&str>> {
    let trimmed = expr.trim();
    if trimmed.starts_with('@') {
        return None;
    }
    if trimmed.is_empty() {
        return Some(Vec::new());
    }
    Some(trimmed.split_whitespace().collect())
}

fn preview_next_runs(schedule: &WireSchedule, now: i64) -> Result<Vec<i64>, &'static str> {
    let wire = serde_json::to_value(schedule).map_err(|_| "invalid_request")?;
    kettu_host_core::desktop::schedules::preview_next_runs(&wire, now)
}

impl Workbench {
    // Resolving a time zone can query the OS, and sparse cron schedules can
    // require a calendar search. Keep both off the GPUI render thread.
    pub(crate) fn schedule_preview(
        &mut self,
        mut schedule: WireSchedule,
        now: i64,
        cx: &mut Context<Self>,
    ) -> Option<Result<Vec<i64>, &'static str>> {
        let host_zone = &self.live_routines.time_zone;
        if !host_zone.is_empty() {
            match &mut schedule {
                WireSchedule::Once { time_zone, .. }
                | WireSchedule::Weekly { time_zone, .. }
                | WireSchedule::Cron { time_zone, .. } => {
                    time_zone.get_or_insert_with(|| host_zone.clone());
                }
                WireSchedule::Every { .. } => {}
            }
        }
        let minute = now / 60_000;
        if let Some(preview) = &self.live_routines.preview
            && preview.schedule == schedule
            && preview.minute == minute
        {
            return preview.result.clone();
        }
        self.live_routines.preview = Some(SchedulePreview {
            schedule: schedule.clone(),
            minute,
            result: None,
        });
        let worker = cx.background_executor().spawn(async move {
            let result = preview_next_runs(&schedule, now);
            (schedule, result)
        });
        cx.spawn(async move |this, cx| {
            let (schedule, result) = worker.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(preview) = &mut this.live_routines.preview
                    && preview.schedule == schedule
                    && preview.minute == minute
                {
                    preview.result = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_routine() -> WireRoutine {
        WireRoutine {
            id: "r-0123456789ab".into(),
            name: "Morning triage".into(),
            prompt: "Summarize PRs.".into(),
            agent_id: "codex".into(),
            project_path: Some("/repo/kettu".into()),
            project_name: Some("kettu".into()),
            enabled: true,
            state: "on".into(),
            schedule: WireSchedule::Weekly {
                days: vec![1, 2, 3, 4, 5],
                time: "09:00".into(),
                time_zone: Some("UTC".into()),
            },
            scope: WireScope {
                level: "read".into(),
                web: false,
            },
            allow_subsessions: false,
            report_policy: None,
            time_limit_minutes: 60,
            kept_run_sessions: 100,
            next_run_at: Some(1_900_000_000_000),
            pause: None,
            active_run: None,
            last_run: None,
            unseen: WireUnseen {
                failed: 0,
                ended: 1,
            },
            runs: 4,
            sessions: 3,
            bot_id: Some("bot-alpha".into()),
            inherit_bot_agent: true,
            read_roots: vec!["/docs/shared".into(), "/docs/wiki".into()],
            read_roots_count: 2,
            permission_mode: Some("accept-edits".into()),
            options_count: 1,
        }
    }

    #[test]
    fn preview_respects_saved_time_zone_and_recomputes_the_offset_for_each_date() {
        let now = 1_804_467_600_000; // Monday, 2027-03-08 09:00 in Shanghai.
        let mut draft = LiveDraft {
            schedule_kind: ScheduleKind::Weekly,
            days: vec![1],
            time: "09:00".into(),
            preserved_time_zone: Some("UTC".into()),
            ..Default::default()
        };
        let preview =
            |d: &LiveDraft| preview_next_runs(&d.build_schedule(now).unwrap(), now).unwrap();
        assert_eq!(preview(&draft)[0], 1_804_496_400_000);
        draft.preserved_time_zone = Some("America/New_York".into());
        assert_eq!(
            preview(&draft),
            vec![1_804_514_400_000, 1_805_115_600_000, 1_805_720_400_000]
        );
        draft.schedule_kind = ScheduleKind::Once;
        draft.once_date = "2027-03-15".into();
        assert_eq!(preview(&draft), vec![1_805_115_600_000]);
        draft.schedule_kind = ScheduleKind::Cron;
        draft.cron_expr = "0 9 * * 1".into();
        assert_eq!(
            preview(&draft),
            vec![1_804_514_400_000, 1_805_115_600_000, 1_805_720_400_000]
        );
    }

    #[test]
    fn advanced_fields_diff_accurately_and_create_payload_includes_them() {
        let orig = sample_routine();
        let mut draft = LiveDraft::from_routine(&orig);
        assert_eq!(draft.build_diff_changes(&orig, 1_800_000_000_000), Ok(None));

        draft.permission_mode = Some("auto".into());
        draft.report_policy = "on_error".into();
        draft.read_roots.push("/docs/specs".into());
        draft.inherit_bot_agent = false;
        let diff = draft
            .build_diff_changes(&orig, 1_800_000_000_000)
            .unwrap()
            .unwrap();
        assert_eq!(diff.get("permissionMode"), Some(&json!("auto")));
        assert_eq!(diff.get("reportPolicy"), Some(&json!("on_error")));
        assert_eq!(
            diff.get("readRoots"),
            Some(&json!(["/docs/shared", "/docs/wiki", "/docs/specs"]))
        );
        assert_eq!(diff.get("inheritBotAgent"), Some(&json!(false)));

        let created = draft.validate_for_create(1_800_000_000_000).unwrap();
        assert_eq!(created["draft"]["permissionMode"], json!("auto"));
        assert_eq!(created["draft"]["reportPolicy"], json!("on_error"));
        assert_eq!(
            created["draft"]["readRoots"],
            json!(["/docs/shared", "/docs/wiki", "/docs/specs"])
        );
    }

    #[test]
    fn partial_update_diff_only_includes_changed_fields_and_keeps_timezone() {
        let orig = sample_routine();
        let mut draft = LiveDraft::from_routine(&orig);
        assert_eq!(draft.build_diff_changes(&orig, 1_800_000_000_000), Ok(None));

        draft.name = "Evening triage".into();
        let diff = draft
            .build_diff_changes(&orig, 1_800_000_000_000)
            .unwrap()
            .unwrap();
        assert_eq!(diff.len(), 1);
        assert_eq!(diff.get("name"), Some(&json!("Evening triage")));
        assert!(!diff.contains_key("botId"));
        assert!(!diff.contains_key("readRoots"));
        assert!(!diff.contains_key("permissionMode"));
        assert!(!diff.contains_key("options"));

        draft.time = "18:30".into();
        let diff2 = draft
            .build_diff_changes(&orig, 1_800_000_000_000)
            .unwrap()
            .unwrap();
        assert_eq!(
            diff2.get("schedule"),
            Some(&json!({
                "kind": "weekly",
                "days": [1, 2, 3, 4, 5],
                "time": "18:30",
                "timeZone": "UTC"
            }))
        );
    }

    #[test]
    fn draft_validation_rejects_missing_required_and_malformed_schedules() {
        let mut draft = LiveDraft::default();
        assert_eq!(
            draft.validate_for_create(1_800_000_000_000),
            Err(DraftError::EmptyPrompt)
        );
        draft.prompt = "Run checks".into();
        assert_eq!(
            draft.validate_for_create(1_800_000_000_000),
            Err(DraftError::MissingAgent)
        );
        draft.agent_id = "codex".into();
        draft.time = "25:00".into();
        assert_eq!(
            draft.validate_for_create(1_800_000_000_000),
            Err(DraftError::InvalidTime)
        );
        draft.time = "09:00".into();
        draft.days.clear();
        assert_eq!(
            draft.validate_for_create(1_800_000_000_000),
            Err(DraftError::EmptyDays)
        );
        draft.schedule_kind = ScheduleKind::Cron;
        draft.cron_expr = "0 9 * *".into();
        assert_eq!(
            draft.validate_for_create(1_800_000_000_000),
            Err(DraftError::InvalidCron)
        );
        draft.cron_expr = "0 9 * * 1-5".into();
        assert!(draft.validate_for_create(1_800_000_000_000).is_ok());
    }

    #[test]
    fn token_and_row_validation_rejects_stale_and_row_switched_responses() {
        let mut state = State {
            list_pending: Some(PendingList { id: 0, token: 7 }),
            ..State::default()
        };

        // Wrong token or wrong row id is ignored.
        let ignored = state.apply_response(0, 8, 0, Ok(json!({ "routines": [] })));
        assert!(!ignored.changed);
        assert!(state.list_pending.is_some());

        // Switching active row before response arrives drops stale payload and triggers reload.
        let switched = state.apply_response(
            0,
            7,
            1,
            Ok(json!({
                "routines": [],
                "problem": null,
                "timeZone": "UTC",
                "agents": [],
                "projects": []
            })),
        );
        assert!(switched.reload_list);
        assert!(!state.loaded);
        assert!(state.dirty);
    }

    #[test]
    fn post_write_refresh_failure_surfaces_error_and_exits_new_draft() {
        let mut state = State {
            view: LiveView::NewDraft,
            mutation_pending: Some(PendingMutation {
                id: 0,
                token: 12,
                kind: MutationKind::Create,
            }),
            ..State::default()
        };
        let created = sample_routine();
        let fx = state.apply_response(
            0,
            12,
            0,
            Ok(json!({
                "action": "create",
                "routine": {
                    "id": created.id,
                    "name": created.name,
                    "prompt": created.prompt,
                    "agentId": created.agent_id,
                    "projectPath": created.project_path,
                    "projectName": created.project_name,
                    "enabled": created.enabled,
                    "state": created.state,
                    "schedule": created.schedule,
                    "scope": created.scope,
                    "allowSubsessions": created.allow_subsessions,
                    "timeLimitMinutes": created.time_limit_minutes,
                    "keptRunSessions": created.kept_run_sessions,
                    "nextRunAt": created.next_run_at,
                    "pause": null,
                    "activeRun": null,
                    "lastRun": null,
                    "unseen": { "failed": 0, "ended": 0 },
                    "runs": 0,
                    "sessions": 0,
                    "botId": null,
                    "inheritBotAgent": false,
                    "readRootsCount": 0,
                    "permissionMode": null,
                    "optionsCount": 0
                },
                "refreshed": false,
                "refreshError": "request_failed"
            })),
        );
        assert!(fx.changed);
        assert_eq!(state.view, LiveView::Detail("r-0123456789ab".into()));
        assert_eq!(state.refresh_error.as_deref(), Some("request_failed"));
        assert_eq!(state.routines.len(), 1);
    }

    #[test]
    fn mutation_response_validates_target_id_and_preserves_switched_selection() {
        let mut state = State::default();
        let first = sample_routine();
        let mut second = sample_routine();
        second.id = "r-fedcba987654".into();
        second.name = "Second routine".into();
        state.routines = vec![first.clone(), second.clone()];

        // Mismatched routineId in a Toggle reply is rejected without mutating state.
        state.mutation_pending = Some(PendingMutation {
            id: 0,
            token: 20,
            kind: MutationKind::Toggle {
                routine_id: first.id.clone(),
            },
        });
        let fx = state.apply_response(
            0,
            20,
            0,
            Ok(json!({
                "action": "toggle",
                "routineId": second.id,
                "refreshed": false
            })),
        );
        assert!(fx.changed);
        assert_eq!(state.action_error.as_deref(), Some("request_failed"));

        // MarkSeen reply with mismatched routineId is rejected without clearing unseen.
        state.action_error = None;
        state.mutation_pending = Some(PendingMutation {
            id: 0,
            token: 21,
            kind: MutationKind::MarkSeen {
                routine_id: first.id.clone(),
            },
        });
        state.apply_response(
            0,
            21,
            0,
            Ok(json!({
                "action": "markSeen",
                "routineId": second.id,
                "refreshed": false
            })),
        );
        assert_eq!(state.action_error.as_deref(), Some("request_failed"));
        assert_eq!(state.routines[0].unseen.ended, 1);

        // Update finishing after the user switched to another routine does not overwrite the new draft.
        state.action_error = None;
        state.view = LiveView::Detail(second.id.clone());
        state.draft = LiveDraft::from_routine(&second);
        state.mutation_pending = Some(PendingMutation {
            id: 0,
            token: 22,
            kind: MutationKind::Update {
                routine_id: first.id.clone(),
            },
        });
        let fx2 = state.apply_response(
            0,
            22,
            0,
            Ok(json!({
                "action": "update",
                "routineId": first.id,
                "refreshed": false,
                "refreshError": "request_failed"
            })),
        );
        assert!(!fx2.sync_inputs);
        assert_eq!(state.draft.name, "Second routine");
    }

    #[test]
    fn mark_all_seen_bot_detach_cron_tokens_and_next_runs_preview_work() {
        let mut state = State::default();
        let first = sample_routine();
        let mut second = sample_routine();
        second.id = "r-fedcba987654".into();
        second.unseen = WireUnseen {
            failed: 2,
            ended: 1,
        };
        state.routines = vec![first.clone(), second.clone()];
        state.mutation_pending = Some(PendingMutation {
            id: 0,
            token: 33,
            kind: MutationKind::MarkAllSeen {
                routine_ids: vec![first.id.clone(), second.id.clone()],
            },
        });
        let fx = state.apply_response(
            0,
            33,
            0,
            Ok(json!({
                "action": "markAllSeen",
                "routineIds": [first.id, second.id],
                "refreshed": false,
                "refreshError": "request_failed"
            })),
        );
        assert!(fx.changed);
        assert_eq!(state.routines[0].unseen.total(), 0);
        assert_eq!(state.routines[1].unseen.total(), 0);

        // Detaching bot clears both botId and inheritBotAgent.
        let mut draft = LiveDraft::from_routine(&first);
        draft.bot_id = None;
        let diff = draft
            .build_diff_changes(&first, 1_800_000_000_000)
            .unwrap()
            .unwrap();
        assert_eq!(diff.get("botId"), Some(&json!(null)));
        assert_eq!(diff.get("inheritBotAgent"), Some(&json!(false)));

        // Cron field breakdown & upcoming runs preview.
        assert_eq!(
            cron_field_tokens("0 9 * * 1-5"),
            Some(vec!["0", "9", "*", "*", "1-5"])
        );
        assert_eq!(cron_field_tokens("@daily"), None);
        let schedule = draft.build_schedule(1_800_000_000_000).unwrap();
        let upcoming = preview_next_runs(&schedule, 1_800_000_000_000).unwrap();
        assert_eq!(upcoming.len(), 3);
        assert!(upcoming.windows(2).all(|w| w[1] > w[0]));

        let failed_run = WireRun {
            id: "run-fail".into(),
            routine_id: first.id.clone(),
            trigger: "scheduled".into(),
            scheduled_for: Some(1_800_000_000_000),
            count: 1,
            status: "failed".into(),
            reason: None,
            session_id: None,
            session_title: None,
            session_archived: false,
            started_at: None,
            ended_at: Some(1_800_000_001_000),
            working_ms: 0,
            stop_reason: Some("error".into()),
            has_error: true,
            summary: None,
            changed_files_count: 0,
        };
        assert!(failed_run.is_failed_without_session());

        // Creating a Bot routine includes botId and inheritBotAgent.
        let mut bot_draft = LiveDraft::from_routine(&first);
        bot_draft.bot_id = Some("bot-alpha".into());
        bot_draft.inherit_bot_agent = true;
        let create_payload = bot_draft.validate_for_create(1_800_000_000_000).unwrap();
        assert_eq!(create_payload["draft"]["botId"], json!("bot-alpha"));
        assert_eq!(create_payload["draft"]["inheritBotAgent"], json!(true));

        // Attaching a Bot to a standalone routine sends both botId and inheritBotAgent.
        let mut standalone = first.clone();
        standalone.bot_id = None;
        standalone.inherit_bot_agent = false;
        let attach_diff = bot_draft
            .build_diff_changes(&standalone, 1_800_000_000_000)
            .unwrap()
            .unwrap();
        assert_eq!(attach_diff.get("botId"), Some(&json!("bot-alpha")));
        assert_eq!(attach_diff.get("inheritBotAgent"), Some(&json!(true)));

        // Read-only archived run session snapshot applies cleanly without unarchiving.
        state.run_session_pending = Some(PendingRunSession {
            id: 0,
            token: 44,
            routine_id: first.id.clone(),
            run_id: "run-arch-1".into(),
            session_id: "sess-arch-1".into(),
        });
        let fx_hist = state.apply_response(
            0,
            44,
            0,
            Ok(json!({
                "action": "readRunSession",
                "routineId": first.id,
                "sessionId": "sess-arch-1",
                "title": "Archived run",
                "status": "ready",
                "archived": true,
                "totalEntries": 1,
                "entries": [
                    { "id": "e1", "role": "assistant", "text": "Summary output", "at": 1_800_000_000_000i64 }
                ]
            })),
        );
        assert!(fx_hist.changed);
        let preview = state
            .run_session_preview
            .as_ref()
            .expect("archived run history stored");
        assert!(preview.archived);
        assert_eq!(preview.entries.len(), 1);
    }
}
