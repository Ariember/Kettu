use crate::ui::Theme;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MarketKind {
    Plugin,
    Skill,
    Mcp,
    Workflow,
    Theme,
}

impl MarketKind {
    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Plugin => t.tr("Plugin", "插件"),
            Self::Skill => t.tr("Skill", "技能"),
            Self::Mcp => "MCP",
            Self::Workflow => t.tr("Workflow", "工作流"),
            Self::Theme => t.tr("Theme", "主题"),
        }
    }

    #[allow(dead_code)]
    pub(crate) fn plural_label(self, t: Theme) -> &'static str {
        match self {
            Self::Plugin => t.tr("Plugins", "插件"),
            Self::Skill => t.tr("Skills", "技能"),
            Self::Mcp => t.tr("MCP servers", "MCP 服务器"),
            Self::Workflow => t.tr("Workflows", "工作流"),
            Self::Theme => t.tr("Themes", "主题"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TileBrand {
    Kettu,
    GitHub,
    GitLab,
    Figma,
    RemoteDesktop,
    Telegram,
    Notion,
    Feishu,
    Linear,
    Playwright,
    Sentry,
    Stripe,
    Chrome,
    Vercel,
    DesignTeal,
    WorkflowTeal,
    ReviewViolet,
    ThemePaper,
    ThemeDefault,
}

#[derive(Clone, Debug)]
pub(crate) struct MarketItem {
    pub(crate) id: &'static str,
    pub(crate) kind: MarketKind,
    pub(crate) featured: bool,
    pub(crate) tile: TileBrand,
    pub(crate) name_en: &'static str,
    pub(crate) name_zh: &'static str,
    pub(crate) publisher: &'static str,
    pub(crate) verified: bool,
    pub(crate) version: &'static str,
    pub(crate) updated_en: &'static str,
    pub(crate) updated_zh: &'static str,
    pub(crate) desc_en: &'static str,
    pub(crate) desc_zh: &'static str,
    pub(crate) runs_en: &'static str,
    pub(crate) runs_zh: &'static str,
    pub(crate) endpoint: &'static str,
    pub(crate) installed: bool,
    pub(crate) enabled: bool,
    pub(crate) agents: Vec<&'static str>,
    pub(crate) workflow_id: Option<&'static str>,
    #[allow(dead_code)]
    pub(crate) theme_swatches: Option<([&'static str; 4], bool)>,
}

pub(crate) const REMOTE_DESKTOP_PLUGIN_ID: &str = "sh.kettu.remote-desktop";

impl MarketItem {
    /// The built-in theme belongs to Installed. Community previews have no
    /// local listing and must stay out of an empty workspace and its search.
    pub(crate) fn is_discoverable(&self, demo: bool) -> bool {
        match (self.kind, self.id) {
            (MarketKind::Theme, "theme-default") => false,
            (MarketKind::Mcp, _) => true,
            (MarketKind::Plugin, REMOTE_DESKTOP_PLUGIN_ID) => {
                cfg!(any(windows, target_os = "macos"))
            }
            _ => demo,
        }
    }

    pub(crate) fn name(&self, t: Theme) -> &'static str {
        t.tr(self.name_en, self.name_zh)
    }

    pub(crate) fn desc(&self, t: Theme) -> &'static str {
        t.tr(self.desc_en, self.desc_zh)
    }

    pub(crate) fn runs(&self, t: Theme) -> &'static str {
        t.tr(self.runs_en, self.runs_zh)
    }

    pub(crate) fn updated(&self, t: Theme) -> &'static str {
        t.tr(self.updated_en, self.updated_zh)
    }

    pub(crate) fn matches_query(&self, raw_q: &str) -> bool {
        let q = raw_q.trim().to_lowercase();
        if q.is_empty() {
            return true;
        }
        [
            self.id,
            self.name_en,
            self.name_zh,
            self.publisher,
            self.desc_en,
            self.desc_zh,
        ]
        .iter()
        .any(|f| f.to_lowercase().contains(&q))
    }
}

pub(crate) struct BuiltinToolGroup {
    pub(crate) icon: &'static str,
    pub(crate) name_en: &'static str,
    pub(crate) name_zh: &'static str,
    pub(crate) count: usize,
}

pub(crate) const BUILTIN_TOOL_GROUPS: &[BuiltinToolGroup] = &[
    BuiltinToolGroup {
        icon: "StackStarIcon",
        name_en: "Artifacts & Canvas",
        name_zh: "产物与画布",
        count: 4,
    },
    BuiltinToolGroup {
        icon: "BrowserIcon",
        name_en: "Browser",
        name_zh: "浏览器",
        count: 3,
    },
    BuiltinToolGroup {
        icon: "Message01Icon",
        name_en: "Sessions & Memory",
        name_zh: "会话与记忆",
        count: 4,
    },
    BuiltinToolGroup {
        icon: "TimeScheduleIcon",
        name_en: "Routines & Marketplace",
        name_zh: "定时任务与市场",
        count: 3,
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum StepMode {
    Auto,
    Input,
    Collab,
    Review,
}

impl StepMode {
    pub(crate) const ALL: [Self; 4] = [Self::Auto, Self::Input, Self::Collab, Self::Review];

    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Input => "input",
            Self::Collab => "collab",
            Self::Review => "review",
        }
    }

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Auto => t.tr("Auto", "自动"),
            Self::Input => t.tr("Input", "输入"),
            Self::Collab => t.tr("Collab", "协作"),
            Self::Review => t.tr("Review", "审阅"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum StepOutput {
    Note,
    Document,
}

impl StepOutput {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Note => "note",
            Self::Document => "document",
        }
    }

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Note => t.tr("Summary note", "摘要提交"),
            Self::Document => t.tr("Document", "文档"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum OutcomeEnd {
    Done,
    Dropped,
}

#[derive(Clone, Debug)]
pub(crate) struct StepOutcome {
    pub(crate) label_en: String,
    pub(crate) label_zh: String,
    pub(crate) to: Vec<String>,
    pub(crate) end: Option<OutcomeEnd>,
    pub(crate) limit: Option<u32>,
}

impl StepOutcome {
    pub(crate) fn label(&self, t: Theme) -> &str {
        if t.zh && !self.label_zh.is_empty() {
            &self.label_zh
        } else {
            &self.label_en
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RunStepStatus {
    Done,
    Running,
    NotStarted,
}

#[derive(Clone, Debug)]
pub(crate) struct WorkflowStep {
    pub(crate) id: String,
    pub(crate) name_en: String,
    pub(crate) name_zh: String,
    pub(crate) mode: StepMode,
    pub(crate) output: StepOutput,
    pub(crate) agent_mark: &'static str,
    pub(crate) agent_en: &'static str,
    pub(crate) agent_zh: &'static str,
    pub(crate) you_see_it: bool,
    pub(crate) prompt_en: String,
    pub(crate) prompt_zh: String,
    pub(crate) outcomes: Vec<StepOutcome>,
    pub(crate) run_status: RunStepStatus,
    pub(crate) run_duration: &'static str,
}

impl WorkflowStep {
    pub(crate) fn name(&self, t: Theme) -> &str {
        if t.zh && !self.name_zh.is_empty() {
            &self.name_zh
        } else {
            &self.name_en
        }
    }

    pub(crate) fn agent_label(&self, t: Theme) -> &'static str {
        t.tr(self.agent_en, self.agent_zh)
    }

    pub(crate) fn prompt(&self, t: Theme) -> &str {
        if t.zh && !self.prompt_zh.is_empty() {
            &self.prompt_zh
        } else {
            &self.prompt_en
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct WorkflowDoc {
    pub(crate) id: String,
    pub(crate) name_en: String,
    pub(crate) name_zh: String,
    pub(crate) short_name: String,
    pub(crate) desc_en: String,
    pub(crate) desc_zh: String,
    pub(crate) send_back_limit: u32,
    pub(crate) steps: Vec<WorkflowStep>,
    pub(crate) yaml_draft: String,
    pub(super) yaml_issue: Option<super::draft::Issue>,
    pub(crate) dirty: bool,
    pub(crate) run_title_en: &'static str,
    pub(crate) run_title_zh: &'static str,
    pub(crate) run_progress: &'static str,
    pub(crate) run_branch: &'static str,
    pub(crate) run_started_at: &'static str,
}

impl WorkflowDoc {
    pub(crate) fn name(&self, t: Theme) -> &str {
        if t.zh && !self.name_zh.is_empty() {
            &self.name_zh
        } else {
            &self.name_en
        }
    }

    pub(crate) fn desc(&self, t: Theme) -> &str {
        if t.zh && !self.desc_zh.is_empty() {
            &self.desc_zh
        } else {
            &self.desc_en
        }
    }

    pub(crate) fn sync_yaml_from_steps(&mut self) {
        // Use JSON string scalars, a YAML subset, even for numeric-looking IDs,
        // multiline prompts and names containing comments or mapping syntax.
        let quote = |value: &str| serde_json::to_string(value).expect("strings are serializable");
        let mut out = String::from("format: 2\n");
        out.push_str(&format!("name: {}\n", quote(&self.name_en)));
        if !self.short_name.is_empty() {
            out.push_str(&format!("short_name: {}\n", quote(&self.short_name)));
        }
        if !self.desc_en.is_empty() {
            out.push_str(&format!("description: {}\n", quote(&self.desc_en)));
        }
        out.push_str(&format!("limits:\n  send_back: {}\n", self.send_back_limit));
        out.push_str("steps:\n");
        for step in &self.steps {
            out.push_str(&format!("  - id: {}\n", quote(&step.id)));
            out.push_str(&format!("    name: {}\n", quote(&step.name_en)));
            out.push_str(&format!("    mode: {}\n", step.mode.code()));
            out.push_str(&format!("    output: {}\n", step.output.code()));
            out.push_str(&format!("    prompt: {}\n", quote(&step.prompt_en)));
            out.push_str("    branches:\n");
            for o in &step.outcomes {
                out.push_str(&format!("      - label: {}\n", quote(&o.label_en)));
                if let Some(end) = o.end {
                    let code = match end {
                        OutcomeEnd::Done => "done",
                        OutcomeEnd::Dropped => "dropped",
                    };
                    out.push_str(&format!("        end: {}\n", code));
                } else if o.to.len() == 1 {
                    out.push_str(&format!("        to: {}\n", quote(&o.to[0])));
                } else if !o.to.is_empty() {
                    out.push_str(&format!(
                        "        to: [{}]\n",
                        o.to.iter()
                            .map(|id| quote(id))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
                if let Some(lim) = o.limit {
                    out.push_str(&format!("        limit: {}\n", lim));
                }
            }
        }
        self.yaml_draft = out;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScheduleKind {
    Once,
    Every,
    Daily,
    Weekly,
    Cron,
}

impl ScheduleKind {
    pub(crate) const ALL: [Self; 5] = [
        Self::Once,
        Self::Every,
        Self::Daily,
        Self::Weekly,
        Self::Cron,
    ];

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Once => t.tr("Once", "一次"),
            Self::Every => t.tr("Every", "每隔"),
            Self::Daily => t.tr("Daily", "每天"),
            Self::Weekly => t.tr("Weekly", "每周"),
            Self::Cron => "Cron",
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct RoutineSchedule {
    pub(crate) kind: ScheduleKind,
    pub(crate) time: String,
    pub(crate) days: Vec<u8>,
    pub(crate) every_hours: u32,
    pub(crate) once_date: String,
    pub(crate) cron_expr: String,
}

impl RoutineSchedule {
    pub(crate) fn display(&self, t: Theme) -> String {
        let short_time = self.time.strip_prefix('0').unwrap_or(&self.time);
        match self.kind {
            ScheduleKind::Daily => {
                if t.zh {
                    format!("每天 {}", short_time)
                } else {
                    format!("Daily {}", short_time)
                }
            }
            ScheduleKind::Weekly => {
                if self.days == vec![1, 2, 3, 4, 5] {
                    if t.zh {
                        format!("工作日 {}", short_time)
                    } else {
                        format!("Weekdays {}", short_time)
                    }
                } else if self.days.len() == 1 {
                    let d = weekday_every(self.days[0], t);
                    format!("{} {}", d, short_time)
                } else if self.days.is_empty() {
                    t.tr("Select days", "请选择星期").to_string()
                } else {
                    let d: Vec<&str> = self.days.iter().map(|&x| weekday_short(x, t)).collect();
                    format!("{} {}", d.join(t.tr(", ", "、")), short_time)
                }
            }
            ScheduleKind::Every => {
                if t.zh {
                    format!("每 {} 小时，从 {} 起算", self.every_hours, short_time)
                } else {
                    format!("Every {}h from {}", self.every_hours, short_time)
                }
            }
            ScheduleKind::Once => {
                if t.zh {
                    format!("{} {}，仅一次", self.once_date, short_time)
                } else {
                    format!("{}, {} once", self.once_date, short_time)
                }
            }
            ScheduleKind::Cron => format!("Cron {}", self.cron_expr.trim()),
        }
    }
}

pub(crate) fn weekday_short(day: u8, t: Theme) -> &'static str {
    match (day % 7, t.zh) {
        (0, true) => "周日",
        (1, true) => "周一",
        (2, true) => "周二",
        (3, true) => "周三",
        (4, true) => "周四",
        (5, true) => "周五",
        (_, true) => "周六",
        (0, false) => "Sun",
        (1, false) => "Mon",
        (2, false) => "Tue",
        (3, false) => "Wed",
        (4, false) => "Thu",
        (5, false) => "Fri",
        (_, false) => "Sat",
    }
}

fn weekday_every(day: u8, t: Theme) -> &'static str {
    match (day % 7, t.zh) {
        (0, true) => "每周日",
        (1, true) => "每周一",
        (2, true) => "每周二",
        (3, true) => "每周三",
        (4, true) => "每周四",
        (5, true) => "每周五",
        (_, true) => "每周六",
        (0, false) => "Sundays",
        (1, false) => "Mondays",
        (2, false) => "Tuesdays",
        (3, false) => "Wednesdays",
        (4, false) => "Thursdays",
        (5, false) => "Fridays",
        (_, false) => "Saturdays",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PermLevel {
    ReadOnly,
    EditProject,
    RunCommands,
}

impl PermLevel {
    pub(crate) const ALL: [Self; 3] = [Self::ReadOnly, Self::EditProject, Self::RunCommands];

    pub(crate) fn title(self, t: Theme) -> &'static str {
        match self {
            Self::ReadOnly => t.tr("Read only", "只读"),
            Self::EditProject => t.tr("Edit the project", "编辑项目"),
            Self::RunCommands => t.tr("Edit and run commands", "编辑并运行命令"),
        }
    }

    pub(crate) fn desc(self, t: Theme) -> &'static str {
        match self {
            Self::ReadOnly => t.tr("Read and search the project.", "读取和搜索项目。"),
            Self::EditProject => t.tr(
                "Also create, change, move and delete files inside the project folder.",
                "还可以在项目文件夹内创建、更改、移动和删除文件。",
            ),
            Self::RunCommands => t.tr(
                "Also run commands, which can do anything you can.",
                "还可以运行命令，这些命令能做你能做的任何事。",
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RoutineRowState {
    Scheduled,
    WaitingApproval,
    UnseenDone,
    UnseenFailed,
}

impl RoutineRowState {
    pub(crate) const ALL: [Self; 4] = [
        Self::Scheduled,
        Self::WaitingApproval,
        Self::UnseenDone,
        Self::UnseenFailed,
    ];

    pub(crate) fn preview_label(self, t: Theme) -> &'static str {
        match self {
            Self::Scheduled => t.tr("Scheduled", "已排期"),
            Self::WaitingApproval => t.tr("Needs approval", "待确认"),
            Self::UnseenDone => t.tr("New result", "新结果徽标"),
            Self::UnseenFailed => t.tr("Failed", "失败徽标"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RunOutcomeKind {
    Succeeded,
    Failed,
    Waiting,
    Skipped,
}

#[derive(Clone, Debug)]
pub(crate) struct RoutineRunRecord {
    pub(crate) when_en: &'static str,
    pub(crate) when_zh: &'static str,
    pub(crate) trigger_en: &'static str,
    pub(crate) trigger_zh: &'static str,
    pub(crate) duration: &'static str,
    pub(crate) outcome: RunOutcomeKind,
    pub(crate) summary_en: &'static str,
    pub(crate) summary_zh: &'static str,
    pub(crate) session_title: Option<&'static str>,
}

#[derive(Clone, Debug)]
pub(crate) struct RoutineItem {
    pub(crate) id: String,
    pub(crate) name_en: String,
    pub(crate) name_zh: String,
    pub(crate) prompt_en: String,
    pub(crate) prompt_zh: String,
    pub(crate) project: Option<String>,
    pub(crate) agent_mark: &'static str,
    pub(crate) agent_label: &'static str,
    pub(crate) bot_owner: Option<(&'static str, &'static str)>,
    pub(crate) enabled: bool,
    pub(crate) state: RoutineRowState,
    pub(crate) status_en: &'static str,
    pub(crate) status_zh: &'static str,
    pub(crate) next_en: &'static str,
    pub(crate) next_zh: &'static str,
    pub(crate) schedule: RoutineSchedule,
    pub(crate) perm_level: PermLevel,
    pub(crate) web_access: bool,
    pub(crate) allow_subsessions: bool,
    pub(crate) time_limit_min: u32,
    pub(crate) kept_sessions: u32,
    pub(crate) runs: Vec<RoutineRunRecord>,
}

impl RoutineItem {
    pub(crate) fn name(&self, t: Theme) -> &str {
        if t.zh && !self.name_zh.is_empty() {
            &self.name_zh
        } else if !self.name_en.is_empty() {
            &self.name_en
        } else {
            t.tr("Untitled routine", "未命名定时任务")
        }
    }

    pub(crate) fn prompt(&self, t: Theme) -> &str {
        if t.zh && !self.prompt_zh.is_empty() {
            &self.prompt_zh
        } else {
            &self.prompt_en
        }
    }

    pub(crate) fn has_unseen(&self) -> bool {
        matches!(
            self.state,
            RoutineRowState::UnseenDone | RoutineRowState::UnseenFailed
        )
    }
}

pub(crate) struct RoutineExample {
    pub(crate) id: &'static str,
    pub(crate) name_en: &'static str,
    pub(crate) name_zh: &'static str,
    pub(crate) prompt_en: &'static str,
    pub(crate) prompt_zh: &'static str,
    pub(crate) schedule: RoutineSchedule,
    pub(crate) perm_level: PermLevel,
    pub(crate) web_access: bool,
}

pub(crate) fn routine_examples() -> Vec<RoutineExample> {
    vec![
        RoutineExample {
            id: "triage",
            name_en: "Morning triage",
            name_zh: "早间整理",
            prompt_en: "Summarize the issues and pull requests opened or updated since the last run, and flag anything urgent.",
            prompt_zh: "总结上次运行以来新开或更新的 issue 和 PR，标出紧急的。",
            schedule: RoutineSchedule {
                kind: ScheduleKind::Weekly,
                time: "09:00".to_string(),
                days: vec![1, 2, 3, 4, 5],
                every_hours: 6,
                once_date: "2026-12-18".to_string(),
                cron_expr: "0 9 * * 1-5".to_string(),
            },
            perm_level: PermLevel::ReadOnly,
            web_access: false,
        },
        RoutineExample {
            id: "tests",
            name_en: "Nightly test sweep",
            name_zh: "夜间测试",
            prompt_en: "Run the full test suite and explain each failure with its likely cause.",
            prompt_zh: "跑完整的测试，逐个说明失败和可能的原因。",
            schedule: RoutineSchedule {
                kind: ScheduleKind::Daily,
                time: "02:00".to_string(),
                days: vec![0, 1, 2, 3, 4, 5, 6],
                every_hours: 6,
                once_date: "2026-12-18".to_string(),
                cron_expr: "0 2 * * *".to_string(),
            },
            perm_level: PermLevel::RunCommands,
            web_access: false,
        },
        RoutineExample {
            id: "dependencies",
            name_en: "Dependency audit",
            name_zh: "依赖检查",
            prompt_en: "Check the dependencies for updates and known vulnerabilities, and say which ones matter.",
            prompt_zh: "查依赖的更新和已知漏洞，说明哪些要紧。",
            schedule: RoutineSchedule {
                kind: ScheduleKind::Weekly,
                time: "08:30".to_string(),
                days: vec![1],
                every_hours: 6,
                once_date: "2026-12-21".to_string(),
                cron_expr: "30 8 * * 1".to_string(),
            },
            perm_level: PermLevel::ReadOnly,
            web_access: true,
        },
        RoutineExample {
            id: "changelog",
            name_en: "Changelog draft",
            name_zh: "更新日志草稿",
            prompt_en: "Draft release notes from the pull requests merged this week, grouped by area.",
            prompt_zh: "按区域整理本周合并的 PR，写出发布说明的草稿。",
            schedule: RoutineSchedule {
                kind: ScheduleKind::Weekly,
                time: "17:00".to_string(),
                days: vec![5],
                every_hours: 6,
                once_date: "2026-12-18".to_string(),
                cron_expr: "0 17 * * 5".to_string(),
            },
            perm_level: PermLevel::ReadOnly,
            web_access: false,
        },
        RoutineExample {
            id: "links",
            name_en: "Docs link check",
            name_zh: "文档链接检查",
            prompt_en: "Find broken links in the docs and list the pages they are on.",
            prompt_zh: "找出文档里失效的链接和它们所在的页面。",
            schedule: RoutineSchedule {
                kind: ScheduleKind::Every,
                time: "00:00".to_string(),
                days: vec![1, 2, 3, 4, 5],
                every_hours: 6,
                once_date: "2026-12-18".to_string(),
                cron_expr: "0 */6 * * *".to_string(),
            },
            perm_level: PermLevel::ReadOnly,
            web_access: true,
        },
        RoutineExample {
            id: "review",
            name_en: "Weekly review",
            name_zh: "每周回顾",
            prompt_en: "Summarize what changed in the project this week and what is still open.",
            prompt_zh: "总结这周项目里改了什么、还有什么没做完。",
            schedule: RoutineSchedule {
                kind: ScheduleKind::Weekly,
                time: "20:00".to_string(),
                days: vec![0],
                every_hours: 6,
                once_date: "2026-12-20".to_string(),
                cron_expr: "0 20 * * 0".to_string(),
            },
            perm_level: PermLevel::ReadOnly,
            web_access: false,
        },
    ]
}

/// Offline descriptions are the subset of the host's LISTINGS we can display
/// without a registry request. Preserve SECTIONS order and leave registry-only
/// facts (e.g. latest version, last update time) unknown.
pub(crate) fn initial_market_items() -> Vec<MarketItem> {
    let all_agents = vec!["ClaudeMark", "CodexMark", "OpenCodeMark"];
    let registry = |id, featured, tile, name, publisher, description, endpoint: &'static str| {
        let (runs_en, runs_zh) = if endpoint.starts_with("npx ") {
            ("Runs locally via npx", "在本地通过 npx 运行")
        } else if endpoint == id {
            ("MCP Registry", "MCP 注册表")
        } else {
            ("Connects via Streamable HTTP", "通过 Streamable HTTP 连接")
        };
        MarketItem {
            id,
            kind: MarketKind::Mcp,
            featured,
            tile,
            name_en: name,
            name_zh: name,
            publisher,
            verified: true,
            version: "",
            updated_en: "—",
            updated_zh: "—",
            desc_en: description,
            desc_zh: description,
            runs_en,
            runs_zh,
            endpoint,
            installed: false,
            enabled: true,
            agents: all_agents.clone(),
            workflow_id: None,
            theme_swatches: None,
        }
    };
    vec![
        registry(
            "io.github.github/github-mcp-server",
            true,
            TileBrand::GitHub,
            "GitHub",
            "github",
            "Connect AI assistants to GitHub - manage repos, issues, PRs, and workflows through natural language.",
            "https://api.githubcopilot.com/mcp/",
        ),
        registry(
            "com.notion/mcp",
            true,
            TileBrand::Notion,
            "Notion",
            "notion.com",
            "Notion's official MCP server: search, read, and update your Notion workspace from AI agents.",
            "https://mcp.notion.com/mcp",
        ),
        registry(
            "app.linear/linear",
            true,
            TileBrand::Linear,
            "Linear",
            "linear.app",
            "Find and manage issues, projects, and documents in your Linear workspace.",
            "https://mcp.linear.app/mcp",
        ),
        registry(
            "com.figma.mcp/mcp",
            true,
            TileBrand::Figma,
            "Figma MCP Server",
            "figma",
            "Connects to Figma Desktop local MCP server (enable Dev Mode and turn on the desktop MCP server in Figma Desktop).",
            "http://127.0.0.1:3845/mcp",
        ),
        registry(
            "io.github.microsoft/playwright-mcp",
            true,
            TileBrand::Playwright,
            "Playwright",
            "microsoft",
            "Playwright Tools for MCP",
            "npx @playwright/mcp@latest",
        ),
        registry(
            "io.github.getsentry/sentry-mcp",
            true,
            TileBrand::Sentry,
            "Sentry",
            "getsentry",
            "MCP server for Sentry - error monitoring, issue tracking, and debugging for AI assistants.",
            "https://mcp.sentry.dev/mcp",
        ),
        registry(
            "com.stripe/mcp",
            true,
            TileBrand::Stripe,
            "Stripe",
            "stripe",
            "MCP server integrating with Stripe - tools",
            "https://mcp.stripe.com",
        ),
        registry(
            "io.github.ChromeDevTools/chrome-devtools-mcp",
            false,
            TileBrand::Chrome,
            "Chrome DevTools MCP",
            "ChromeDevTools",
            "MCP server for Chrome DevTools",
            "npx chrome-devtools-mcp@latest",
        ),
        registry(
            "com.gitlab/mcp",
            false,
            TileBrand::GitLab,
            "GitLab",
            "gitlab-org",
            "Official GitLab MCP Server",
            "com.gitlab/mcp",
        ),
        registry(
            "com.vercel/vercel-mcp",
            false,
            TileBrand::Vercel,
            "Vercel",
            "vercel",
            "An MCP server for Vercel",
            "https://mcp.vercel.com",
        ),
        // src/host-services/native-plugins/host.ts — createRemoteDesktopManifestEntry.
        MarketItem {
            id: REMOTE_DESKTOP_PLUGIN_ID,
            kind: MarketKind::Plugin,
            featured: true,
            tile: TileBrand::RemoteDesktop,
            name_en: "Remote Desktop",
            name_zh: "远程桌面",
            publisher: "Kettu",
            verified: true,
            version: "1.0.0",
            updated_en: "—",
            updated_zh: "—",
            desc_en: "Stream this computer’s screen and control mouse and keyboard from your paired Kettu desktop, web, or mobile devices over end-to-end encryption.",
            desc_zh: "通过端到端加密通道，从你已配对的桌面、网页或移动设备实时查看并操控此电脑的桌面画面。",
            runs_en: "Native plugin · macOS and Windows",
            runs_zh: "原生插件 · macOS 与 Windows",
            endpoint: REMOTE_DESKTOP_PLUGIN_ID,
            installed: false,
            enabled: false,
            agents: Vec::new(),
            workflow_id: None,
            theme_swatches: None,
        },
        MarketItem {
            id: "telegram-bot",
            kind: MarketKind::Plugin,
            featured: true,
            tile: TileBrand::Telegram,
            name_en: "Telegram Bot",
            name_zh: "Telegram Bot 渠道",
            publisher: "Kettu",
            verified: true,
            version: "1.1.0",
            updated_en: "4 days ago",
            updated_zh: "4 天前",
            desc_en: "Connect Telegram to Kettu Bots via local long polling for two-way chat and task dispatch.",
            desc_zh: "通过本机直连长轮询，把 Telegram 接入 Kettu Bots 进行双向对话与任务分派。",
            runs_en: "Runs in Kettu plugin host",
            runs_zh: "在 Kettu 插件宿主运行",
            endpoint: "kettu-plugin://kettu/telegram-bot",
            installed: false,
            enabled: true,
            agents: all_agents.clone(),
            workflow_id: None,
            theme_swatches: None,
        },
        MarketItem {
            id: "wf-tdd",
            kind: MarketKind::Workflow,
            featured: true,
            tile: TileBrand::WorkflowTeal,
            name_en: "Test-driven development",
            name_zh: "测试先行开发",
            publisher: "Kettu",
            verified: true,
            version: "2.1.0",
            updated_en: "2 days ago",
            updated_zh: "2 天前",
            desc_en: "Write behavior as a spec for your review first, turn it into failing tests, then implement until every test passes.",
            desc_zh: "先把行为写成规格交你审阅，再把它变成会失败的测试，然后开发到测试全部通过，过程中不断交叉核验。",
            runs_en: "4-step workflow · format v2",
            runs_zh: "4 步工作流 · format v2",
            endpoint: "workflows/test-driven-development.yaml",
            installed: false,
            enabled: true,
            agents: all_agents.clone(),
            workflow_id: Some("wf-tdd"),
            theme_swatches: None,
        },
        MarketItem {
            id: "theme-paper",
            kind: MarketKind::Theme,
            featured: true,
            tile: TileBrand::ThemePaper,
            name_en: "Paper",
            name_zh: "Paper",
            publisher: "Kettu",
            verified: true,
            version: "1.3.0",
            updated_en: "5 days ago",
            updated_zh: "5 天前",
            desc_en: "Warm paper palette with Inter, Source Serif 4 and JetBrains Mono — Kettu's classic reading and coding theme.",
            desc_zh: "Warm paper palette with Inter, Source Serif 4 and JetBrains Mono — Kettu's classic reading and coding theme.",
            runs_en: "Theme Format v1 · Light + Dark",
            runs_zh: "主题格式 v1 · 亮/暗双模式",
            endpoint: "theme://kettu/paper",
            installed: false,
            enabled: false,
            agents: Vec::new(),
            workflow_id: None,
            theme_swatches: Some((
                ["bot-figure-paper", "send", "control-on", "bot-figure-ink"],
                true,
            )),
        },
        MarketItem {
            id: "feishu-lark",
            kind: MarketKind::Plugin,
            featured: true,
            tile: TileBrand::Feishu,
            name_en: "Feishu / Lark Bot",
            name_zh: "飞书 / Lark Bot 渠道",
            publisher: "Kettu",
            verified: true,
            version: "1.2.1",
            updated_en: "6 days ago",
            updated_zh: "6 天前",
            desc_en: "Connect Feishu / Lark via official long connection to Kettu Bots with interactive two-way cards.",
            desc_zh: "通过飞书 / Lark 官方长连接，把飞书接入 Kettu Bots 并以互动卡片双向交互。",
            runs_en: "Runs in Kettu plugin host",
            runs_zh: "在 Kettu 插件宿主运行",
            endpoint: "kettu-plugin://kettu/feishu-lark",
            installed: false,
            enabled: true,
            agents: all_agents.clone(),
            workflow_id: None,
            theme_swatches: None,
        },
        MarketItem {
            id: "wf-feature-dev",
            kind: MarketKind::Workflow,
            featured: false,
            tile: TileBrand::WorkflowTeal,
            name_en: "Feature development",
            name_zh: "功能开发",
            publisher: "Kettu",
            verified: true,
            version: "2.4.0",
            updated_en: "2 days ago",
            updated_zh: "2 天前",
            desc_en: "Research, design, plan, implement on Claude Code, cross-review on Codex, and ship.",
            desc_zh: "在 Claude Code 完成调研、设计、计划与实现，由 Codex 交叉审查后交付。",
            runs_en: "6-step workflow · format v2",
            runs_zh: "6 步工作流 · format v2",
            endpoint: "workflows/feature-development.yaml",
            installed: false,
            enabled: true,
            agents: all_agents.clone(),
            workflow_id: Some("wf-feature-dev"),
            theme_swatches: None,
        },
        MarketItem {
            id: "wf-bug-fix",
            kind: MarketKind::Workflow,
            featured: false,
            tile: TileBrand::WorkflowTeal,
            name_en: "Bug investigation & fix",
            name_zh: "问题排查与修复",
            publisher: "Kettu",
            verified: true,
            version: "2.0.1",
            updated_en: "5 days ago",
            updated_zh: "5 天前",
            desc_en: "Reproduce the failure with a failing test, trace root cause, patch, and cross-verify.",
            desc_zh: "用失败测试复现问题，定位根因并修复，再交由另一智能体交叉核验。",
            runs_en: "3-step workflow · format v2",
            runs_zh: "3 步工作流 · format v2",
            endpoint: "workflows/bug-investigation.yaml",
            installed: false,
            enabled: true,
            agents: all_agents.clone(),
            workflow_id: Some("wf-bug-fix"),
            theme_swatches: None,
        },
        MarketItem {
            id: "frontend-design",
            kind: MarketKind::Skill,
            featured: false,
            tile: TileBrand::DesignTeal,
            name_en: "Frontend design",
            name_zh: "前端设计",
            publisher: "Kettu",
            verified: true,
            version: "2.1.0",
            updated_en: "1 week ago",
            updated_zh: "1 周前",
            desc_en: "Craft distinctive, production-grade interfaces with intentional typography and motion.",
            desc_zh: "打造排版克制、动效自然的生产级前端界面。",
            runs_en: "SKILL.md mounted into selected agents",
            runs_zh: "在所选智能体挂载 SKILL.md",
            endpoint: "skill://kettu/frontend-design",
            installed: false,
            enabled: true,
            agents: all_agents.clone(),
            workflow_id: None,
            theme_swatches: None,
        },
        MarketItem {
            id: "code-review",
            kind: MarketKind::Skill,
            featured: false,
            tile: TileBrand::ReviewViolet,
            name_en: "Code review",
            name_zh: "代码审查",
            publisher: "Kettu",
            verified: true,
            version: "1.5.0",
            updated_en: "1 week ago",
            updated_zh: "1 周前",
            desc_en: "Structured security, performance, and edge-case review before opening a pull request.",
            desc_zh: "提交拉取请求前的安全、性能与边界条件结构化审查。",
            runs_en: "SKILL.md mounted into selected agents",
            runs_zh: "在所选智能体挂载 SKILL.md",
            endpoint: "skill://kettu/code-review",
            installed: false,
            enabled: true,
            agents: all_agents,
            workflow_id: None,
            theme_swatches: None,
        },
        MarketItem {
            id: "theme-default",
            kind: MarketKind::Theme,
            featured: false,
            tile: TileBrand::ThemeDefault,
            name_en: "Kettu Default",
            name_zh: "Kettu 默认主题",
            publisher: "Kettu",
            verified: true,
            version: "1.0.0",
            updated_en: "Built-in",
            updated_zh: "内置",
            desc_en: "Light and dark built-in workbench surfaces with Inter, Manrope, and JetBrains Mono.",
            desc_zh: "内置亮暗双色工作台主题，采用 Inter、Manrope 与 JetBrains Mono 字体。",
            runs_en: "Built-in theme · Light + Dark",
            runs_zh: "内置主题 · 亮/暗双模式",
            endpoint: "theme://kettu/default",
            installed: true,
            enabled: true,
            agents: Vec::new(),
            workflow_id: None,
            theme_swatches: Some((["bg-app", "control-on", "send", "syntax-string"], true)),
        },
    ]
}

pub(crate) fn initial_workflows() -> Vec<WorkflowDoc> {
    let mut tdd = WorkflowDoc {
        id: "wf-tdd".to_string(),
        name_en: "Test-driven development".to_string(),
        name_zh: "测试先行开发".to_string(),
        short_name: "TDD".to_string(),
        desc_en: "Write behavior as a spec for your review first, turn it into failing tests, then implement until every test passes.".to_string(),
        desc_zh: "先把行为写成规格交你审阅，再把它变成会失败的测试，然后开发到测试全部通过，过程中不断交叉核验。".to_string(),
        send_back_limit: 3,
        steps: vec![
            WorkflowStep {
                id: "spec".to_string(),
                name_en: "Spec".to_string(),
                name_zh: "行为规格".to_string(),
                mode: StepMode::Collab,
                output: StepOutput::Document,
                agent_mark: "ClaudeMark",
                agent_en: "Claude Code · Claude Opus 4.6",
                agent_zh: "Claude Code · Claude Opus 4.6",
                you_see_it: true,
                prompt_en: "Draft the target behavior and acceptance cases for review.".to_string(),
                prompt_zh: "将目标行为与验收边界整理为规格说明供你审阅。".to_string(),
                outcomes: vec![StepOutcome {
                    label_en: "Approved".to_string(),
                    label_zh: "规格确认".to_string(),
                    to: vec!["failing-tests".to_string()],
                    end: None,
                    limit: None,
                }],
                run_status: RunStepStatus::NotStarted,
                run_duration: "",
            },
            WorkflowStep {
                id: "failing-tests".to_string(),
                name_en: "Failing tests".to_string(),
                name_zh: "失败测试".to_string(),
                mode: StepMode::Auto,
                output: StepOutput::Note,
                agent_mark: "ClaudeMark",
                agent_en: "Claude Code · Claude Opus 4.6",
                agent_zh: "Claude Code · Claude Opus 4.6",
                you_see_it: false,
                prompt_en: "Translate each spec requirement into failing automated tests.".to_string(),
                prompt_zh: "把每条规格转化为会失败的自动化测试用例。".to_string(),
                outcomes: vec![StepOutcome {
                    label_en: "Tests written".to_string(),
                    label_zh: "用例就绪".to_string(),
                    to: vec!["implement".to_string()],
                    end: None,
                    limit: None,
                }],
                run_status: RunStepStatus::NotStarted,
                run_duration: "",
            },
            WorkflowStep {
                id: "implement".to_string(),
                name_en: "Implement".to_string(),
                name_zh: "开发实现".to_string(),
                mode: StepMode::Auto,
                output: StepOutput::Note,
                agent_mark: "ClaudeMark",
                agent_en: "Claude Code · Claude Opus 4.6",
                agent_zh: "Claude Code · Claude Opus 4.6",
                you_see_it: false,
                prompt_en: "Implement minimal clean code until the test suite passes.".to_string(),
                prompt_zh: "编写精简清晰的实现代码直到全部测试通过。".to_string(),
                outcomes: vec![StepOutcome {
                    label_en: "Green".to_string(),
                    label_zh: "测试通过".to_string(),
                    to: vec!["verify".to_string()],
                    end: None,
                    limit: None,
                }],
                run_status: RunStepStatus::NotStarted,
                run_duration: "",
            },
            WorkflowStep {
                id: "verify".to_string(),
                name_en: "Cross-verify".to_string(),
                name_zh: "交叉核验".to_string(),
                mode: StepMode::Review,
                output: StepOutput::Note,
                agent_mark: "CodexMark",
                agent_en: "Codex · GPT-5.4 · Another agent",
                agent_zh: "Codex · GPT-5.4 · 另一智能体",
                you_see_it: false,
                prompt_en: "Audit test coverage and implementation against the spec.".to_string(),
                prompt_zh: "对照规格独立核查测试覆盖度与实现质量。".to_string(),
                outcomes: vec![
                    StepOutcome {
                        label_en: "Done".to_string(),
                        label_zh: "完成".to_string(),
                        to: Vec::new(),
                        end: Some(OutcomeEnd::Done),
                        limit: None,
                    },
                    StepOutcome {
                        label_en: "Changes needed".to_string(),
                        label_zh: "需修改".to_string(),
                        to: vec!["implement".to_string()],
                        end: None,
                        limit: Some(3),
                    },
                ],
                run_status: RunStepStatus::NotStarted,
                run_duration: "",
            },
        ],
        yaml_draft: String::new(),
        yaml_issue: None,
        dirty: false,
        run_title_en: "Test-driven development",
        run_title_zh: "测试先行开发",
        run_progress: "0/4",
        run_branch: "main",
        run_started_at: "Template",
    };
    tdd.sync_yaml_from_steps();

    let mut feature_dev = WorkflowDoc {
        id: "wf-feature-dev".to_string(),
        name_en: "Feature development".to_string(),
        name_zh: "功能开发".to_string(),
        short_name: "Feature dev".to_string(),
        desc_en:
            "Research, design, plan, implement on Claude Code, cross-review on Codex, and ship."
                .to_string(),
        desc_zh: "在 Claude Code 完成调研、设计、计划与实现，由 Codex 交叉审查后交付。".to_string(),
        send_back_limit: 3,
        steps: vec![
            WorkflowStep {
                id: "research".to_string(),
                name_en: "Research".to_string(),
                name_zh: "调研".to_string(),
                mode: StepMode::Auto,
                output: StepOutput::Note,
                agent_mark: "ClaudeMark",
                agent_en: "Claude Code · Claude Opus 4.6",
                agent_zh: "Claude Code · Claude Opus 4.6",
                you_see_it: false,
                prompt_en:
                    "Inspect affected code paths and confirm whether the task is worth doing."
                        .to_string(),
                prompt_zh: "检查相关代码路径并评估需求是否值得推进。".to_string(),
                outcomes: vec![
                    StepOutcome {
                        label_en: "Continue".to_string(),
                        label_zh: "继续".to_string(),
                        to: vec!["design".to_string()],
                        end: None,
                        limit: None,
                    },
                    StepOutcome {
                        label_en: "Not worth doing".to_string(),
                        label_zh: "不值得做".to_string(),
                        to: Vec::new(),
                        end: Some(OutcomeEnd::Dropped),
                        limit: None,
                    },
                ],
                run_status: RunStepStatus::Done,
                run_duration: "2 m",
            },
            WorkflowStep {
                id: "design".to_string(),
                name_en: "Design".to_string(),
                name_zh: "设计".to_string(),
                mode: StepMode::Auto,
                output: StepOutput::Document,
                agent_mark: "ClaudeMark",
                agent_en: "Claude Code · Claude Opus 4.6",
                agent_zh: "Claude Code · Claude Opus 4.6",
                you_see_it: false,
                prompt_en: "Write a concise design document for the feature and edge cases."
                    .to_string(),
                prompt_zh: "为功能结构与边界条件编写简明设计文档。".to_string(),
                outcomes: vec![StepOutcome {
                    label_en: "Designed".to_string(),
                    label_zh: "完成设计".to_string(),
                    to: vec!["plan".to_string()],
                    end: None,
                    limit: None,
                }],
                run_status: RunStepStatus::Done,
                run_duration: "4 m",
            },
            WorkflowStep {
                id: "plan".to_string(),
                name_en: "Plan".to_string(),
                name_zh: "计划".to_string(),
                mode: StepMode::Collab,
                output: StepOutput::Document,
                agent_mark: "ClaudeMark",
                agent_en: "Claude Code · Claude Opus 4.6",
                agent_zh: "Claude Code · Claude Opus 4.6",
                you_see_it: true,
                prompt_en: "Outline the implementation steps and test cases.".to_string(),
                prompt_zh: "列出分步实现计划与测试用例。".to_string(),
                outcomes: vec![StepOutcome {
                    label_en: "Planned".to_string(),
                    label_zh: "完成计划".to_string(),
                    to: vec!["build".to_string()],
                    end: None,
                    limit: None,
                }],
                run_status: RunStepStatus::Done,
                run_duration: "3 m",
            },
            WorkflowStep {
                id: "build".to_string(),
                name_en: "Build".to_string(),
                name_zh: "构建".to_string(),
                mode: StepMode::Auto,
                output: StepOutput::Note,
                agent_mark: "ClaudeMark",
                agent_en: "Claude Code · Claude Opus 4.6",
                agent_zh: "Claude Code · Claude Opus 4.6",
                you_see_it: false,
                prompt_en: "Implement the planned changes and pass local checks.".to_string(),
                prompt_zh: "按计划完成代码改动并通过本地检查。".to_string(),
                outcomes: vec![StepOutcome {
                    label_en: "Built".to_string(),
                    label_zh: "完成构建".to_string(),
                    to: vec!["code-review".to_string()],
                    end: None,
                    limit: None,
                }],
                run_status: RunStepStatus::Done,
                run_duration: "7 m",
            },
            WorkflowStep {
                id: "code-review".to_string(),
                name_en: "Code review".to_string(),
                name_zh: "代码审查".to_string(),
                mode: StepMode::Review,
                output: StepOutput::Note,
                agent_mark: "CodexMark",
                agent_en: "Codex · GPT-5.4 · Another agent",
                agent_zh: "Codex · GPT-5.4 · 另一智能体",
                you_see_it: false,
                prompt_en: "Review the diff independently and run verification checks.".to_string(),
                prompt_zh: "独立审查代码改动并核对测试结果。".to_string(),
                outcomes: vec![
                    StepOutcome {
                        label_en: "Approved".to_string(),
                        label_zh: "通过".to_string(),
                        to: vec!["ship".to_string()],
                        end: None,
                        limit: None,
                    },
                    StepOutcome {
                        label_en: "Changes needed".to_string(),
                        label_zh: "需修改".to_string(),
                        to: vec!["build".to_string()],
                        end: None,
                        limit: Some(3),
                    },
                    StepOutcome {
                        label_en: "Checks failed".to_string(),
                        label_zh: "检查失败".to_string(),
                        to: vec!["build".to_string()],
                        end: None,
                        limit: Some(3),
                    },
                ],
                run_status: RunStepStatus::Running,
                run_duration: "2 m",
            },
            WorkflowStep {
                id: "ship".to_string(),
                name_en: "Ship".to_string(),
                name_zh: "交付".to_string(),
                mode: StepMode::Auto,
                output: StepOutput::Note,
                agent_mark: "OpenCodeMark",
                agent_en: "Picked when it starts",
                agent_zh: "开始时再选",
                you_see_it: false,
                prompt_en: "Prepare final summary and branch handoff.".to_string(),
                prompt_zh: "整理交付摘要并准备分支合入。".to_string(),
                outcomes: vec![StepOutcome {
                    label_en: "Done".to_string(),
                    label_zh: "完成".to_string(),
                    to: Vec::new(),
                    end: Some(OutcomeEnd::Done),
                    limit: None,
                }],
                run_status: RunStepStatus::NotStarted,
                run_duration: "",
            },
        ],
        yaml_draft: String::new(),
        yaml_issue: None,
        dirty: false,
        run_title_en: "CSV & JSON export for weekly habit reports",
        run_title_zh: "每周习惯报表的 CSV 与 JSON 导出",
        run_progress: "5/6",
        run_branch: "task/habit-export",
        run_started_at: "12:11 PM",
    };
    feature_dev.sync_yaml_from_steps();

    let mut bug_fix = WorkflowDoc {
        id: "wf-bug-fix".to_string(),
        name_en: "Bug investigation & fix".to_string(),
        name_zh: "问题排查与修复".to_string(),
        short_name: "Bug fix".to_string(),
        desc_en:
            "Reproduce the failure with a failing test, trace root cause, patch, and cross-verify."
                .to_string(),
        desc_zh: "用失败测试复现问题，定位根因并修复，再交由另一智能体交叉核验。".to_string(),
        send_back_limit: 3,
        steps: vec![
            WorkflowStep {
                id: "reproduce".to_string(),
                name_en: "Reproduce".to_string(),
                name_zh: "复现测试".to_string(),
                mode: StepMode::Auto,
                output: StepOutput::Note,
                agent_mark: "ClaudeMark",
                agent_en: "Claude Code · Claude Opus 4.6",
                agent_zh: "Claude Code · Claude Opus 4.6",
                you_see_it: false,
                prompt_en: "Add a failing test that reproduces the reported bug.".to_string(),
                prompt_zh: "编写能够稳定复现问题的失败测试用例。".to_string(),
                outcomes: vec![StepOutcome {
                    label_en: "Reproduced".to_string(),
                    label_zh: "已复现".to_string(),
                    to: vec!["patch".to_string()],
                    end: None,
                    limit: None,
                }],
                run_status: RunStepStatus::NotStarted,
                run_duration: "",
            },
            WorkflowStep {
                id: "patch".to_string(),
                name_en: "Patch".to_string(),
                name_zh: "修复根因".to_string(),
                mode: StepMode::Auto,
                output: StepOutput::Note,
                agent_mark: "ClaudeMark",
                agent_en: "Claude Code · Claude Opus 4.6",
                agent_zh: "Claude Code · Claude Opus 4.6",
                you_see_it: false,
                prompt_en: "Fix the root cause and run affected tests.".to_string(),
                prompt_zh: "修复根因并运行相关测试。".to_string(),
                outcomes: vec![StepOutcome {
                    label_en: "Patched".to_string(),
                    label_zh: "已修复".to_string(),
                    to: vec!["verify".to_string()],
                    end: None,
                    limit: None,
                }],
                run_status: RunStepStatus::NotStarted,
                run_duration: "",
            },
            WorkflowStep {
                id: "verify".to_string(),
                name_en: "Verify".to_string(),
                name_zh: "交叉核验".to_string(),
                mode: StepMode::Review,
                output: StepOutput::Note,
                agent_mark: "CodexMark",
                agent_en: "Codex · GPT-5.4 · Another agent",
                agent_zh: "Codex · GPT-5.4 · 另一智能体",
                you_see_it: false,
                prompt_en: "Verify the fix on a second agent.".to_string(),
                prompt_zh: "由另一智能体核验修复结果。".to_string(),
                outcomes: vec![
                    StepOutcome {
                        label_en: "Done".to_string(),
                        label_zh: "完成".to_string(),
                        to: Vec::new(),
                        end: Some(OutcomeEnd::Done),
                        limit: None,
                    },
                    StepOutcome {
                        label_en: "Changes needed".to_string(),
                        label_zh: "需修改".to_string(),
                        to: vec!["patch".to_string()],
                        end: None,
                        limit: Some(3),
                    },
                ],
                run_status: RunStepStatus::NotStarted,
                run_duration: "",
            },
        ],
        yaml_draft: String::new(),
        yaml_issue: None,
        dirty: false,
        run_title_en: "Bug investigation & fix",
        run_title_zh: "问题排查与修复",
        run_progress: "0/3",
        run_branch: "main",
        run_started_at: "Template",
    };
    bug_fix.sync_yaml_from_steps();

    vec![tdd, feature_dev, bug_fix]
}

pub(crate) fn initial_routines() -> Vec<RoutineItem> {
    Vec::new()
}

pub(crate) fn preview_sample_runs() -> Vec<RoutineRunRecord> {
    vec![
        RoutineRunRecord {
            when_en: "Preview · 09:00",
            when_zh: "预览样本 · 09:00",
            trigger_en: "UI sample (scheduled)",
            trigger_zh: "界面样本（排期）",
            duration: "1m 12s",
            outcome: RunOutcomeKind::Succeeded,
            summary_en: "[UI layout preview — not executed] Completed read-only summary card state.",
            summary_zh: "[界面布局预览 — 未实际执行] 只读摘要完成态条目样式展示。",
            session_title: None,
        },
        RoutineRunRecord {
            when_en: "Preview · 08:30",
            when_zh: "预览样本 · 08:30",
            trigger_en: "UI sample (approval)",
            trigger_zh: "界面样本（待确认）",
            duration: "0m 24s",
            outcome: RunOutcomeKind::Waiting,
            summary_en: "[UI layout preview — not executed] Waiting for permission approval state.",
            summary_zh: "[界面布局预览 — 未实际执行] 权限超出上限时的等待确认状态样式。",
            session_title: None,
        },
        RoutineRunRecord {
            when_en: "Preview · Yesterday",
            when_zh: "预览样本 · 昨天",
            trigger_en: "UI sample (failed)",
            trigger_zh: "界面样本（失败）",
            duration: "2m 05s",
            outcome: RunOutcomeKind::Failed,
            summary_en: "[UI layout preview — not executed] Error state when a test command exits non-zero.",
            summary_zh: "[界面布局预览 — 未实际执行] 运行命令返回非零退出码时的错误提示样式。",
            session_title: None,
        },
        RoutineRunRecord {
            when_en: "Preview · Mon",
            when_zh: "预览样本 · 周一",
            trigger_en: "UI sample (paused)",
            trigger_zh: "界面样本（跳过）",
            duration: "0s",
            outcome: RunOutcomeKind::Skipped,
            summary_en: "[UI layout preview — not executed] Skipped when plan quota is below 10%.",
            summary_zh: "[界面布局预览 — 未实际执行] 套餐余量低于 10% 时的自动暂停跳过样式。",
            session_title: None,
        },
    ]
}

pub(crate) fn preview_sample_routines() -> Vec<RoutineItem> {
    let examples = routine_examples();
    examples
        .into_iter()
        .take(3)
        .enumerate()
        .map(|(idx, ex)| {
            let (state, bot_owner, status_en, status_zh, runs) = match idx {
                0 => (
                    RoutineRowState::UnseenDone,
                    None,
                    "In-memory preview · Not scheduled",
                    "内存界面预览 · 未接入调度",
                    preview_sample_runs(),
                ),
                1 => (
                    RoutineRowState::WaitingApproval,
                    None,
                    "Preview: waiting approval state",
                    "预览态：等待权限确认",
                    Vec::new(),
                ),
                _ => (
                    RoutineRowState::UnseenFailed,
                    Some(("Release Bot", "release-bot")),
                    "In-memory preview · Bot filter sample",
                    "内存界面预览 · Bot 筛选样本",
                    Vec::new(),
                ),
            };
            RoutineItem {
                id: format!("rt-preview-{}", ex.id),
                name_en: ex.name_en.to_string(),
                name_zh: ex.name_zh.to_string(),
                prompt_en: ex.prompt_en.to_string(),
                prompt_zh: ex.prompt_zh.to_string(),
                project: None,
                agent_mark: if idx == 1 { "CodexMark" } else { "ClaudeMark" },
                agent_label: if idx == 1 {
                    "Codex · GPT-5.4"
                } else {
                    "Claude Code · Claude Opus 4.6"
                },
                bot_owner,
                enabled: idx != 2,
                state,
                status_en,
                status_zh,
                next_en: "Preview only",
                next_zh: "仅界面预览",
                schedule: ex.schedule,
                perm_level: ex.perm_level,
                web_access: ex.web_access,
                allow_subsessions: false,
                time_limit_min: 30,
                kept_sessions: 20,
                runs,
            }
        })
        .collect()
}
