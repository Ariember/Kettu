//! Pure presentation models and responsive layout math for the live agent/model picker.
use crate::{
    host::live::{
        Agent, Availability, Choice, Live, label, mark,
        options::{self, Group, Item, Kind, Phase},
    },
    session::Session,
    ui::Theme,
};

pub(super) const MODEL_FILTER_THRESHOLD: usize = 6;

pub(in crate::composer) fn show_model_filter(count: usize) -> bool {
    count > MODEL_FILTER_THRESHOLD
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PickerLayout {
    pub width: f32,
    pub height: f32,
    pub rail_width: f32,
    pub slot_size: f32,
    pub mark_size: f32,
    pub row_height: f32,
    pub compact: bool,
}

impl PickerLayout {
    pub(super) fn compute(composer_width: f32, viewport_w: f32, viewport_h: f32) -> Self {
        let width_budget = if viewport_w > 0. {
            viewport_w - 16.
        } else {
            composer_width - 16.
        };
        let width = width_budget.clamp(248., 420.);
        let height = if viewport_h > 0. {
            (viewport_h - 140.).clamp(220., 386.)
        } else {
            360.
        };
        let narrow_rail = width < 300.;
        let compact = width < 330. || height < 300.;
        Self {
            width,
            height,
            rail_width: if narrow_rail { 42. } else { 48. },
            slot_size: if narrow_rail { 32. } else { 36. },
            mark_size: if narrow_rail { 16. } else { 18. },
            row_height: if compact { 32. } else { 34. },
            compact,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum OptionsView<'a> {
    Missing,
    Loading,
    Saving,
    Failed(&'a str),
    Ready(&'a [Group]),
}

impl<'a> OptionsView<'a> {
    pub(super) fn from_state(state: Option<&'a options::State>) -> Self {
        let Some(state) = state else {
            return Self::Missing;
        };
        match &state.phase {
            Phase::Loading => Self::Loading,
            Phase::Saving(_) => Self::Saving,
            Phase::Failed(err) => Self::Failed(err.as_str()),
            Phase::Ready(menu) => Self::Ready(&menu.groups),
        }
    }

    pub(super) fn group(&self, kind: Kind) -> Option<&'a Group> {
        let Self::Ready(groups) = self else {
            return None;
        };
        groups
            .iter()
            .find(|group| group.kind == kind && !group.choices.is_empty())
    }
}

pub(super) struct SessionSnapshot<'a> {
    pub is_draft: bool,
    pub running: bool,
    pub project: &'a str,
    pub agent_id: &'a str,
    pub session_mark: &'static str,
    pub checked: Option<&'a Agent>,
    pub checking: bool,
    pub slot_error: Option<&'a str>,
    pub host_model: Option<&'a str>,
    pub host_effort: Option<&'a str>,
    pub live_agents: Option<&'a [Agent]>,
    pub live_error: Option<&'a str>,
    pub live_reason: Option<&'a str>,
    pub options: OptionsView<'a>,
}

impl<'a> SessionSnapshot<'a> {
    pub(super) fn from_live(
        session: &'a Session,
        live: &'a Live,
        live_reason: Option<&'a str>,
    ) -> Self {
        Self {
            is_draft: session.is_draft(),
            running: session.running,
            project: session.project.as_str(),
            agent_id: session.live.agent_id.as_str(),
            session_mark: session.agent,
            checked: session.live.checked.as_deref(),
            checking: session.live.checking.is_some(),
            slot_error: session.live.error.as_deref(),
            host_model: session
                .host_info
                .model
                .as_deref()
                .filter(|s| !s.trim().is_empty()),
            host_effort: session
                .host_info
                .effort
                .as_deref()
                .filter(|s| !s.trim().is_empty()),
            live_agents: live.agents.as_deref(),
            live_error: live.error.as_deref(),
            live_reason,
            options: OptionsView::from_state(session.option_state()),
        }
    }

    pub(super) fn listed_agent(&self, id: &str) -> Option<&'a Agent> {
        self.live_agents
            .unwrap_or_default()
            .iter()
            .find(|agent| agent.id == id)
    }

    pub(super) fn active_agent_name(&self) -> Option<&'a str> {
        if let Some(checked) = self.checked {
            return Some(checked.name.as_str());
        }
        if !self.agent_id.is_empty() {
            return Some(
                self.listed_agent(self.agent_id)
                    .map_or(self.agent_id, |agent| agent.name.as_str()),
            );
        }
        None
    }

    pub(super) fn active_effort(&self) -> Option<&'a str> {
        if let Some(effort) = self.host_effort {
            return Some(effort);
        }
        if let Some(group) = self.options.group(Kind::Effort)
            && let Some(choice) = selected_or_pending_choice(group)
        {
            return Some(choice.name.as_str());
        }
        None
    }

    pub(super) fn active_speed_badge(&self) -> Option<(&'a str, SpeedTone)> {
        let group = self.options.group(Kind::Speed)?;
        let choice = group.choices.iter().find(|c| c.selected)?;
        let tone = speed_badge_tone(&choice.name)?;
        Some((choice.name.as_str(), tone))
    }
}

fn selected_or_pending_choice(group: &Group) -> Option<&Item> {
    group
        .choices
        .iter()
        .find(|choice| choice.selected)
        .or_else(|| group.choices.iter().find(|choice| choice.pending))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DotTone {
    Accent,
    Attention,
    Danger,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RailItem {
    pub id: String,
    pub name: String,
    pub icon: &'static str,
    pub selected: bool,
    pub disabled: bool,
    pub dimmed: bool,
    pub dot: Option<DotTone>,
    pub tooltip: String,
}

pub(super) fn build_rail(snap: &SessionSnapshot<'_>, t: Theme) -> Vec<RailItem> {
    let agents = snap.live_agents.unwrap_or_default();
    let mut items = Vec::with_capacity(agents.len() + 1);
    let mut has_active = false;

    for agent in agents {
        let selected = !snap.agent_id.is_empty() && snap.agent_id == agent.id;
        if selected {
            has_active = true;
        }
        let disabled = !snap.is_draft && !selected;
        let dimmed = disabled || (!selected && agent.state == Availability::Missing);
        let dot = rail_dot(snap, agent.state, selected, disabled);
        let state_label = rail_state_label(snap, agent.state, selected, disabled, t);
        let tooltip = format!("{} · {}", agent.name, state_label);
        items.push(RailItem {
            id: agent.id.clone(),
            name: agent.name.clone(),
            icon: mark(&agent.id),
            selected,
            disabled,
            dimmed,
            dot,
            tooltip,
        });
    }

    // Keep the current session's agent visible in the rail even before the catalog arrives.
    if !has_active && !snap.agent_id.is_empty() {
        let name = snap.active_agent_name().unwrap_or(snap.agent_id).to_owned();
        let icon = if snap.is_draft {
            mark(snap.agent_id)
        } else {
            snap.session_mark
        };
        let state_label = if !snap.is_draft {
            t.tr("Current session", "当前会话")
        } else if snap.checking {
            t.tr("Checking…", "检查中…")
        } else if snap.checked.is_some() {
            t.tr("Ready", "就绪")
        } else if snap.slot_error == Some("auth_required") {
            t.tr("Sign in required", "需要登录")
        } else if snap.slot_error.is_some() {
            t.tr("Check failed", "检查失败")
        } else {
            t.tr("Selected", "已选择")
        };
        items.insert(
            0,
            RailItem {
                id: snap.agent_id.to_owned(),
                name: name.clone(),
                icon,
                selected: true,
                disabled: false,
                dimmed: false,
                dot: rail_dot(snap, Availability::Available, true, false),
                tooltip: format!("{name} · {state_label}"),
            },
        );
    }

    items
}

fn rail_dot(
    snap: &SessionSnapshot<'_>,
    state: Availability,
    selected: bool,
    disabled: bool,
) -> Option<DotTone> {
    if disabled {
        return None;
    }
    if selected {
        if snap.checking {
            return Some(DotTone::Accent);
        }
        if let Some(error) = snap.slot_error {
            return Some(if error == "auth_required" {
                DotTone::Attention
            } else {
                DotTone::Danger
            });
        }
        if snap.checked.is_some() || !snap.is_draft {
            return None;
        }
    }
    match state {
        Availability::AuthRequired => Some(DotTone::Attention),
        Availability::Unavailable => Some(DotTone::Danger),
        Availability::Available | Availability::Unchecked | Availability::Missing => None,
    }
}

fn rail_state_label(
    snap: &SessionSnapshot<'_>,
    state: Availability,
    selected: bool,
    disabled: bool,
    t: Theme,
) -> &'static str {
    if disabled {
        return t.tr("Locked to current conversation", "已建会话无法更换智能体");
    }
    if !snap.is_draft && selected {
        return t.tr("Current session", "当前会话");
    }
    if selected && snap.checking {
        return t.tr("Checking…", "检查中…");
    }
    if selected && snap.checked.is_some() {
        return t.tr("Ready", "就绪");
    }
    if selected && snap.slot_error == Some("auth_required") {
        return t.tr("Sign in required", "需要登录");
    }
    if selected && snap.slot_error.is_some() {
        return t.tr("Retry check", "点击重试");
    }
    match state {
        Availability::Available => t.tr("Available", "可用"),
        Availability::Unchecked => t.tr("Click to check", "点击检查"),
        Availability::Missing => t.tr("Not installed", "未安装"),
        Availability::AuthRequired => t.tr("Sign in required", "需要登录"),
        Availability::Unavailable => t.tr("Unavailable", "不可用"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HeaderTagTone {
    Muted,
    Attention,
    Danger,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct HeaderView {
    pub title: String,
    pub subtitle: Option<String>,
    pub tag_tone: HeaderTagTone,
    pub locked_session: bool,
    pub can_retry_agent: bool,
}

pub(super) fn build_header(snap: &SessionSnapshot<'_>, t: Theme) -> HeaderView {
    if !snap.is_draft {
        let title = snap
            .active_agent_name()
            .unwrap_or_else(|| t.tr("Current agent", "当前智能体"))
            .to_owned();
        let (subtitle, tag_tone) = match snap.options {
            OptionsView::Missing | OptionsView::Loading => (
                Some(t.tr("Loading…", "加载中…").into()),
                HeaderTagTone::Muted,
            ),
            OptionsView::Saving => (
                Some(t.tr("Applying…", "应用中…").into()),
                HeaderTagTone::Muted,
            ),
            OptionsView::Failed(_) => (
                Some(t.tr("Load failed", "加载失败").into()),
                HeaderTagTone::Danger,
            ),
            OptionsView::Ready(_) => (
                snap.options
                    .group(Kind::Model)
                    .map(|g| model_count_label(g.choices.len(), t)),
                HeaderTagTone::Muted,
            ),
        };
        return HeaderView {
            title,
            subtitle,
            tag_tone,
            locked_session: true,
            can_retry_agent: false,
        };
    }

    if snap.agent_id.is_empty() {
        let title = if snap.live_agents.is_none() && snap.live_error.is_none() {
            t.tr("Local agents", "本机智能体")
        } else {
            t.tr("Choose an agent", "选择智能体")
        };
        let subtitle = if snap.live_agents.is_none() && snap.live_error.is_none() {
            Some(t.tr("Detecting…", "检测中…").into())
        } else {
            snap.live_agents
                .filter(|list| !list.is_empty())
                .map(|list| agent_count_label(list.len(), t))
        };
        return HeaderView {
            title: title.into(),
            subtitle,
            tag_tone: HeaderTagTone::Muted,
            locked_session: false,
            can_retry_agent: false,
        };
    }

    let title = snap.active_agent_name().unwrap_or(snap.agent_id).to_owned();
    let availability = snap.listed_agent(snap.agent_id).map(|agent| agent.state);
    if snap.checking {
        return HeaderView {
            title,
            subtitle: Some(t.tr("Checking…", "检查中…").into()),
            tag_tone: HeaderTagTone::Muted,
            locked_session: false,
            can_retry_agent: false,
        };
    }
    if let Some(checked) = snap.checked {
        let subtitle = if checked.models.is_empty() {
            Some(t.tr("Ready", "就绪").into())
        } else {
            Some(model_count_label(checked.models.len(), t))
        };
        return HeaderView {
            title,
            subtitle,
            tag_tone: HeaderTagTone::Muted,
            locked_session: false,
            can_retry_agent: false,
        };
    }
    if snap.slot_error == Some("auth_required") || availability == Some(Availability::AuthRequired)
    {
        return HeaderView {
            title,
            subtitle: Some(t.tr("Sign in required", "需要登录").into()),
            tag_tone: HeaderTagTone::Attention,
            locked_session: false,
            can_retry_agent: !snap.project.is_empty(),
        };
    }
    if snap.slot_error.is_some() {
        return HeaderView {
            title,
            subtitle: Some(t.tr("Check failed", "检查失败").into()),
            tag_tone: HeaderTagTone::Danger,
            locked_session: false,
            can_retry_agent: !snap.project.is_empty(),
        };
    }
    let (subtitle, tag_tone) = match availability {
        Some(Availability::Missing) => (
            Some(t.tr("Not installed", "未安装").into()),
            HeaderTagTone::Muted,
        ),
        Some(Availability::Unavailable) => (
            Some(t.tr("Unavailable", "不可用").into()),
            HeaderTagTone::Danger,
        ),
        _ => (None, HeaderTagTone::Muted),
    };
    HeaderView {
        title,
        subtitle,
        tag_tone,
        locked_session: false,
        can_retry_agent: !snap.project.is_empty(),
    }
}

fn model_count_label(count: usize, t: Theme) -> String {
    if t.zh {
        format!("{count} 个模型")
    } else if count == 1 {
        "1 model".into()
    } else {
        format!("{count} models")
    }
}

fn agent_count_label(count: usize, t: Theme) -> String {
    if t.zh {
        format!("{count} 个智能体")
    } else if count == 1 {
        "1 agent".into()
    } else {
        format!("{count} agents")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StateCardAction {
    RetryLive,
    RetryAgent,
    CheckAgent,
    ReloadOptions,
    ChooseProject,
    OpenSettings,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StateCard {
    pub icon: &'static str,
    pub tinted_mark: bool,
    pub danger_icon: bool,
    pub title: String,
    pub desc: String,
    pub primary_action: Option<(StateCardAction, &'static str)>,
    pub show_settings: bool,
}

#[derive(Clone)]
pub(super) enum BodyView<'a> {
    Skeleton,
    State(StateCard),
    DraftModels {
        agent_id: &'a str,
        choices: &'a [Choice],
        selected: Option<&'a str>,
    },
    SessionReady {
        has_models: bool,
        has_settings: bool,
    },
}

pub(super) fn classify_body<'a>(snap: &SessionSnapshot<'a>, t: Theme) -> BodyView<'a> {
    if let Some(err) = snap.live_error {
        return BodyView::State(StateCard {
            icon: "Alert02Icon",
            tinted_mark: false,
            danger_icon: true,
            title: t.tr("Local service unavailable", "本机服务不可用").into(),
            desc: label(err, t).into(),
            primary_action: Some((StateCardAction::RetryLive, t.tr("Retry", "重试"))),
            show_settings: false,
        });
    }

    if !snap.is_draft {
        if let Some(reason) = snap.live_reason {
            let can_retry = snap.slot_error.is_some();
            return BodyView::State(StateCard {
                icon: snap.session_mark,
                tinted_mark: true,
                danger_icon: false,
                title: snap
                    .active_agent_name()
                    .unwrap_or_else(|| t.tr("Current session", "当前会话"))
                    .to_owned(),
                desc: label(reason, t).into(),
                primary_action: can_retry
                    .then_some((StateCardAction::RetryLive, t.tr("Retry", "重试"))),
                show_settings: false,
            });
        }
        return match snap.options {
            OptionsView::Missing | OptionsView::Loading => BodyView::Skeleton,
            OptionsView::Saving => BodyView::State(StateCard {
                icon: snap.session_mark,
                tinted_mark: true,
                danger_icon: false,
                title: t.tr("Applying selection…", "正在应用所选配置…").into(),
                desc: t
                    .tr(
                        "Waiting for the host to confirm your change.",
                        "正在等待主机确认所选更改。",
                    )
                    .into(),
                primary_action: None,
                show_settings: false,
            }),
            OptionsView::Failed(err) => BodyView::State(StateCard {
                icon: snap.session_mark,
                tinted_mark: true,
                danger_icon: false,
                title: t.tr("Couldn’t load options", "无法加载选项").into(),
                desc: options::error_label(err, t).into(),
                primary_action: Some((
                    StateCardAction::ReloadOptions,
                    t.tr("Reload options", "重新加载选项"),
                )),
                show_settings: false,
            }),
            OptionsView::Ready(_) => {
                let has_models = snap.options.group(Kind::Model).is_some();
                let has_settings = snap.options.group(Kind::Effort).is_some()
                    || snap.options.group(Kind::Speed).is_some();
                if !has_models && !has_settings {
                    BodyView::State(StateCard {
                        icon: snap.session_mark,
                        tinted_mark: true,
                        danger_icon: false,
                        title: t.tr("No model options", "没有可切换的模型选项").into(),
                        desc: t
                            .tr(
                                "The agent offers no choices for this setting.",
                                "智能体未提供此设置的可选项。",
                            )
                            .into(),
                        primary_action: None,
                        show_settings: false,
                    })
                } else {
                    BodyView::SessionReady {
                        has_models,
                        has_settings,
                    }
                }
            }
        };
    }

    // Draft session states.
    if snap.live_agents.is_none() && snap.agent_id.is_empty() {
        return BodyView::Skeleton;
    }
    if snap.live_agents.is_some_and(|list| list.is_empty()) && snap.agent_id.is_empty() {
        return BodyView::State(StateCard {
            icon: "ComputerTerminal01Icon",
            tinted_mark: false,
            danger_icon: false,
            title: t.tr("No local agents found", "未找到本机智能体").into(),
            desc: t
                .tr(
                    "Install a local agent CLI, then reconnect.",
                    "安装本机智能体的命令行工具后重新连接。",
                )
                .into(),
            primary_action: Some((
                StateCardAction::OpenSettings,
                t.tr("Manage agents…", "管理智能体…"),
            )),
            show_settings: false,
        });
    }
    if snap.project.is_empty() {
        return BodyView::State(StateCard {
            icon: "FolderMark",
            tinted_mark: false,
            danger_icon: false,
            title: t.tr("Choose a project first", "请先选择项目").into(),
            desc: label("select_project", t).into(),
            primary_action: Some((
                StateCardAction::ChooseProject,
                t.tr("Choose a project", "选择项目"),
            )),
            show_settings: false,
        });
    }
    if snap.agent_id.is_empty() {
        return BodyView::State(StateCard {
            icon: "ComputerTerminal01Icon",
            tinted_mark: false,
            danger_icon: false,
            title: t.tr("Choose an agent", "选择智能体").into(),
            desc: t
                .tr(
                    "Select an agent on the left to see its models.",
                    "点击左侧的智能体图标查看可用模型。",
                )
                .into(),
            primary_action: None,
            show_settings: false,
        });
    }
    if snap.checking {
        return BodyView::Skeleton;
    }
    if let Some(checked) = snap.checked {
        return BodyView::DraftModels {
            agent_id: checked.id.as_str(),
            choices: &checked.models,
            selected: checked.model.as_deref(),
        };
    }

    let agent_name = snap.active_agent_name().unwrap_or(snap.agent_id);
    let availability = snap.listed_agent(snap.agent_id).map(|agent| agent.state);
    let icon = mark(snap.agent_id);
    if snap.slot_error == Some("auth_required") || availability == Some(Availability::AuthRequired)
    {
        return BodyView::State(StateCard {
            icon,
            tinted_mark: true,
            danger_icon: false,
            title: if t.zh {
                format!("{agent_name} 还没登录")
            } else {
                format!("{agent_name} isn’t signed in")
            },
            desc: label("auth_required", t).into(),
            primary_action: Some((StateCardAction::RetryAgent, t.tr("Retry", "重试"))),
            show_settings: true,
        });
    }
    if availability == Some(Availability::Missing) {
        return BodyView::State(StateCard {
            icon,
            tinted_mark: true,
            danger_icon: false,
            title: if t.zh {
                format!("{agent_name} 尚未安装")
            } else {
                format!("{agent_name} isn’t installed")
            },
            desc: t
                .tr(
                    "Install the CLI and make sure it is on PATH, then retry.",
                    "请先安装命令行工具并确认已加入 PATH，然后重试。",
                )
                .into(),
            primary_action: Some((StateCardAction::RetryAgent, t.tr("Retry", "重试"))),
            show_settings: true,
        });
    }
    if let Some(err) = snap.slot_error {
        return BodyView::State(StateCard {
            icon,
            tinted_mark: true,
            danger_icon: false,
            title: if t.zh {
                format!("没能读取 {agent_name} 的模型")
            } else {
                format!("Couldn’t read {agent_name}’s models")
            },
            desc: label(err, t).into(),
            primary_action: Some((StateCardAction::RetryAgent, t.tr("Retry", "重试"))),
            show_settings: true,
        });
    }

    BodyView::State(StateCard {
        icon,
        tinted_mark: true,
        danger_icon: false,
        title: if t.zh {
            format!("检查 {agent_name}")
        } else {
            format!("Check {agent_name}")
        },
        desc: t
            .tr(
                "Load available models and options for this project.",
                "加载此项目下可用的模型与选项。",
            )
            .into(),
        primary_action: Some((StateCardAction::CheckAgent, t.tr("Check", "检查"))),
        show_settings: false,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SpeedTone {
    Accent,
    Intense,
}

pub(super) fn is_intense_effort(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "max" | "xhigh" | "ultra" | "highest" | "extreme"
    ) || name.contains("极高")
        || name.contains("最高")
}

pub(super) fn speed_badge_tone(name: &str) -> Option<SpeedTone> {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty()
        || lower.contains("standard")
        || lower.contains("normal")
        || lower.contains("default")
        || lower == "off"
        || name.contains("标准")
        || name.contains("默认")
        || name.contains("常规")
    {
        return None;
    }
    if lower.contains("ultra")
        || lower.contains("turbo")
        || lower.contains("max")
        || name.contains("极速")
        || name.contains("超快")
    {
        return Some(SpeedTone::Intense);
    }
    Some(SpeedTone::Accent)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TriggerView {
    pub mark: Option<&'static str>,
    pub loading_icon: bool,
    pub dot: Option<DotTone>,
    pub label: String,
    pub muted_label: bool,
    pub effort: Option<String>,
    pub effort_intense: bool,
    pub speed_badge: Option<(String, SpeedTone)>,
    pub status_detail: Option<&'static str>,
    pub aria_label: String,
}

pub(super) fn build_trigger(snap: &SessionSnapshot<'_>, width: f32, t: Theme) -> TriggerView {
    let show_effort = width >= 320.;
    let show_speed = width >= 400.;
    let show_status_detail = width >= 360.;

    if !snap.is_draft {
        let agent_name = snap.active_agent_name().unwrap_or(snap.agent_id);
        let label = snap
            .host_model
            .unwrap_or(if agent_name.is_empty() {
                t.tr("Host default", "主机默认模型")
            } else {
                agent_name
            })
            .to_owned();
        let effort = snap.active_effort().map(str::to_owned);
        let effort_intense = effort.as_deref().is_some_and(is_intense_effort);
        let speed_badge = show_speed
            .then(|| {
                snap.active_speed_badge()
                    .map(|(name, tone)| (name.to_owned(), tone))
            })
            .flatten();
        let dot = snap.slot_error.map(|err| {
            if err == "auth_required" {
                DotTone::Attention
            } else {
                DotTone::Danger
            }
        });
        let aria_label = match &effort {
            Some(level) => format!("{label} · {level}"),
            None => label.clone(),
        };
        return TriggerView {
            mark: Some(snap.session_mark),
            loading_icon: false,
            dot,
            label,
            muted_label: false,
            effort: effort.filter(|_| show_effort),
            effort_intense,
            speed_badge,
            status_detail: None,
            aria_label,
        };
    }

    // Draft trigger states.
    if snap.agent_id.is_empty() {
        let detecting = snap.live_agents.is_none() && snap.live_error.is_none();
        let label = if detecting {
            t.tr("Detecting agents…", "正在检测智能体…")
        } else {
            t.tr("Choose agent", "选择智能体")
        }
        .to_owned();
        return TriggerView {
            mark: None,
            loading_icon: detecting,
            dot: snap.live_error.map(|_| DotTone::Danger),
            label: label.clone(),
            muted_label: true,
            effort: None,
            effort_intense: false,
            speed_badge: None,
            status_detail: None,
            aria_label: label,
        };
    }

    let icon_name = mark(snap.agent_id);
    let agent_name = snap.active_agent_name().unwrap_or(snap.agent_id);

    if snap.checking {
        let label = if show_status_detail {
            agent_name.to_owned()
        } else {
            t.tr("Checking…", "检查中…").to_owned()
        };
        let status_detail = show_status_detail.then_some(t.tr("Checking…", "检查中…"));
        let aria_label = format!("{agent_name} · {}", t.tr("Checking…", "检查中…"));
        return TriggerView {
            mark: Some(icon_name),
            loading_icon: false,
            dot: Some(DotTone::Accent),
            label,
            muted_label: false,
            effort: None,
            effort_intense: false,
            speed_badge: None,
            status_detail,
            aria_label,
        };
    }

    if let Some(checked) = snap.checked {
        let label = checked
            .label(false)
            .unwrap_or_else(|| {
                if checked.models.is_empty() {
                    checked.name.as_str()
                } else {
                    t.tr("Host default", "主机默认模型")
                }
            })
            .to_owned();
        let effort = snap.active_effort().map(str::to_owned);
        let effort_intense = effort.as_deref().is_some_and(is_intense_effort);
        let speed_badge = show_speed
            .then(|| {
                snap.active_speed_badge()
                    .map(|(name, tone)| (name.to_owned(), tone))
            })
            .flatten();
        let aria_label = match &effort {
            Some(level) => format!("{label} · {level}"),
            None => label.clone(),
        };
        return TriggerView {
            mark: Some(icon_name),
            loading_icon: false,
            dot: None,
            label,
            muted_label: false,
            effort: effort.filter(|_| show_effort),
            effort_intense,
            speed_badge,
            status_detail: None,
            aria_label,
        };
    }

    let (dot, detail) = if snap.slot_error == Some("auth_required") {
        (Some(DotTone::Attention), Some(t.tr("Sign in", "需登录")))
    } else if snap.slot_error.is_some() {
        (Some(DotTone::Danger), Some(t.tr("Retry", "重试")))
    } else {
        (None, None)
    };
    let aria_label = match detail {
        Some(status) => format!("{agent_name} · {status}"),
        None => agent_name.to_owned(),
    };
    TriggerView {
        mark: Some(icon_name),
        loading_icon: false,
        dot,
        label: agent_name.to_owned(),
        muted_label: false,
        effort: None,
        effort_intense: false,
        speed_badge: None,
        status_detail: detail.filter(|_| show_status_detail),
        aria_label,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme(zh: bool) -> Theme {
        Theme {
            dark: false,
            zh,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    fn make_agent(id: &str, name: &str, state: Availability) -> Agent {
        Agent {
            id: id.into(),
            name: name.into(),
            state,
            models: Vec::new(),
            modes: Vec::new(),
            model: None,
            mode: None,
        }
    }

    fn base_draft<'a>(agents: Option<&'a [Agent]>) -> SessionSnapshot<'a> {
        SessionSnapshot {
            is_draft: true,
            running: false,
            project: "/work/app",
            agent_id: "",
            session_mark: "ComputerTerminal01Icon",
            checked: None,
            checking: false,
            slot_error: None,
            host_model: None,
            host_effort: None,
            live_agents: agents,
            live_error: None,
            live_reason: None,
            options: OptionsView::Missing,
        }
    }

    #[test]
    fn layout_clamps_for_wide_and_small_windows() {
        let wide = PickerLayout::compute(680., 1280., 800.);
        assert_eq!(wide.width, 420.);
        assert_eq!(wide.height, 386.);
        assert_eq!(wide.rail_width, 48.);
        assert!(!wide.compact);

        let small = PickerLayout::compute(280., 300., 360.);
        assert_eq!(small.width, 284.);
        assert_eq!(small.height, 220.);
        assert_eq!(small.rail_width, 42.);
        assert!(small.compact);

        let tiny_fallback = PickerLayout::compute(200., 0., 0.);
        assert_eq!(tiny_fallback.width, 248.);
        assert_eq!(tiny_fallback.height, 360.);
    }

    #[test]
    fn rail_locks_other_agents_in_existing_session_and_synthesizes_missing_catalog() {
        let agents = [
            make_agent("claude-code", "Claude Code", Availability::Available),
            make_agent("codex", "Codex", Availability::AuthRequired),
            make_agent("opencode", "OpenCode", Availability::Missing),
        ];

        // Existing session locks every agent except its own.
        let mut snap = base_draft(Some(&agents));
        snap.is_draft = false;
        snap.agent_id = "codex";
        snap.session_mark = "CodexMark";
        let rail = build_rail(&snap, theme(true));
        assert_eq!(rail.len(), 3);
        assert!(rail[0].disabled && !rail[0].selected);
        assert!(!rail[1].disabled && rail[1].selected);
        assert!(rail[2].disabled && !rail[2].selected);
        assert!(rail[0].tooltip.contains("已建会话无法更换智能体"));

        // Existing session before Live.agents arrives still shows its own rail slot.
        let mut early = base_draft(None);
        early.is_draft = false;
        early.agent_id = "claude-code";
        early.session_mark = "ClaudeMark";
        let early_rail = build_rail(&early, theme(false));
        assert_eq!(early_rail.len(), 1);
        assert_eq!(early_rail[0].id, "claude-code");
        assert!(early_rail[0].selected && !early_rail[0].disabled);
    }

    #[test]
    fn rail_updates_dots_when_backend_pushes_updated_agent_states() {
        let first_push = [
            make_agent("claude-code", "Claude Code", Availability::Unchecked),
            make_agent("codex", "Codex", Availability::Unchecked),
        ];
        let snap1 = base_draft(Some(&first_push));
        let rail1 = build_rail(&snap1, theme(false));
        assert!(rail1.iter().all(|item| item.dot.is_none() && !item.dimmed));

        let second_push = [
            make_agent("claude-code", "Claude Code", Availability::Available),
            make_agent("codex", "Codex", Availability::AuthRequired),
            make_agent("devin", "Devin", Availability::Unavailable),
            make_agent("opencode", "OpenCode", Availability::Missing),
        ];
        let snap2 = base_draft(Some(&second_push));
        let rail2 = build_rail(&snap2, theme(false));
        assert_eq!(rail2[0].dot, None);
        assert_eq!(rail2[1].dot, Some(DotTone::Attention));
        assert_eq!(rail2[2].dot, Some(DotTone::Danger));
        assert!(rail2[3].dimmed);
    }

    #[test]
    fn body_classification_covers_loading_failed_retry_and_ready_states() {
        let agents = [make_agent("codex", "Codex", Availability::Available)];

        // Detecting before agents arrive.
        let detecting = base_draft(None);
        assert!(matches!(
            classify_body(&detecting, theme(false)),
            BodyView::Skeleton
        ));

        // Missing project prompts project selection before checking agents.
        let mut no_project = base_draft(Some(&agents));
        no_project.project = "";
        match classify_body(&no_project, theme(true)) {
            BodyView::State(card) => {
                assert_eq!(
                    card.primary_action,
                    Some((StateCardAction::ChooseProject, "选择项目"))
                );
            }
            _ => panic!("expected project state card"),
        }

        // Checking selected agent shows skeleton rows.
        let mut checking = base_draft(Some(&agents));
        checking.agent_id = "codex";
        checking.checking = true;
        assert!(matches!(
            classify_body(&checking, theme(false)),
            BodyView::Skeleton
        ));

        // Auth failure offers retry + settings.
        let mut auth_fail = base_draft(Some(&agents));
        auth_fail.agent_id = "codex";
        auth_fail.slot_error = Some("auth_required");
        match classify_body(&auth_fail, theme(true)) {
            BodyView::State(card) => {
                assert!(card.title.contains("还没登录"));
                assert_eq!(
                    card.primary_action,
                    Some((StateCardAction::RetryAgent, "重试"))
                );
                assert!(card.show_settings);
            }
            _ => panic!("expected auth state card"),
        }

        // Generic check failure offers retry.
        let mut failed = base_draft(Some(&agents));
        failed.agent_id = "codex";
        failed.slot_error = Some("agent_check_failed");
        match classify_body(&failed, theme(false)) {
            BodyView::State(card) => {
                assert!(card.title.contains("Couldn’t read Codex"));
                assert_eq!(
                    card.primary_action,
                    Some((StateCardAction::RetryAgent, "Retry"))
                );
            }
            _ => panic!("expected failed state card"),
        }

        // Existing session options failure offers Reload options.
        let mut session_failed = base_draft(Some(&agents));
        session_failed.is_draft = false;
        session_failed.agent_id = "codex";
        session_failed.session_mark = "CodexMark";
        session_failed.options = OptionsView::Failed("conflict");
        match classify_body(&session_failed, theme(false)) {
            BodyView::State(card) => {
                assert_eq!(
                    card.primary_action,
                    Some((StateCardAction::ReloadOptions, "Reload options"))
                );
            }
            _ => panic!("expected reload state card"),
        }
    }

    #[test]
    fn trigger_reflects_detecting_checking_failed_effort_and_speed_badges() {
        let detecting = base_draft(None);
        let trig = build_trigger(&detecting, 500., theme(true));
        assert!(trig.mark.is_none() && trig.loading_icon && trig.muted_label);
        assert_eq!(trig.label, "正在检测智能体…");

        let mut checked_agent = make_agent("claude-code", "Claude Code", Availability::Available);
        checked_agent.models.push(Choice {
            id: "opus".into(),
            name: "Claude Opus 4.6".into(),
            full_access: false,
        });
        checked_agent.model = Some("opus".into());

        let groups = [
            Group {
                kind: Kind::Effort,
                disabled: false,
                choices: vec![
                    Item {
                        name: "Medium".into(),
                        selected: false,
                        pending: false,
                        full_access: false,
                    },
                    Item {
                        name: "Max".into(),
                        selected: true,
                        pending: false,
                        full_access: false,
                    },
                ],
            },
            Group {
                kind: Kind::Speed,
                disabled: false,
                choices: vec![
                    Item {
                        name: "Standard".into(),
                        selected: false,
                        pending: false,
                        full_access: false,
                    },
                    Item {
                        name: "Fast".into(),
                        selected: true,
                        pending: false,
                        full_access: false,
                    },
                ],
            },
        ];

        let mut ready = base_draft(None);
        ready.agent_id = "claude-code";
        ready.checked = Some(&checked_agent);
        ready.options = OptionsView::Ready(&groups);

        let wide_trig = build_trigger(&ready, 460., theme(false));
        assert_eq!(wide_trig.mark, Some("ClaudeMark"));
        assert_eq!(wide_trig.label, "Claude Opus 4.6");
        assert_eq!(wide_trig.effort.as_deref(), Some("Max"));
        assert!(wide_trig.effort_intense);
        assert_eq!(
            wide_trig.speed_badge,
            Some(("Fast".into(), SpeedTone::Accent))
        );

        // Narrow composer folds speed badge and effort cleanly.
        let narrow_trig = build_trigger(&ready, 300., theme(false));
        assert_eq!(narrow_trig.effort, None);
        assert_eq!(narrow_trig.speed_badge, None);

        // Failed draft agent shows warning dot and retry hint when wide.
        let mut failed = base_draft(None);
        failed.agent_id = "codex";
        failed.slot_error = Some("auth_required");
        let fail_trig = build_trigger(&failed, 400., theme(true));
        assert_eq!(fail_trig.dot, Some(DotTone::Attention));
        assert_eq!(fail_trig.status_detail, Some("需登录"));
    }

    #[test]
    fn speed_and_effort_helpers_classify_standard_and_intense_tiers() {
        assert_eq!(speed_badge_tone("Standard"), None);
        assert_eq!(speed_badge_tone("标准"), None);
        assert_eq!(speed_badge_tone("Fast"), Some(SpeedTone::Accent));
        assert_eq!(speed_badge_tone("Ultrafast"), Some(SpeedTone::Intense));
        assert_eq!(speed_badge_tone("极速"), Some(SpeedTone::Intense));

        assert!(!is_intense_effort("Medium"));
        assert!(is_intense_effort("Max"));
        assert!(is_intense_effort("极高"));

        assert!(!show_model_filter(0));
        assert!(!show_model_filter(6));
        assert!(show_model_filter(7));
    }
}
