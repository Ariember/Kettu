//! Pure presentation models and responsive layout math for the live agent/model picker.
use crate::{
    host::live::{
        Agent, Availability, Choice, Live, ModelOrigin, label, mark,
        options::{self, Group, Item, Kind, Phase},
    },
    session::{Session, UsagePlan},
    ui::Theme,
    usage_live::PlanCard,
};

pub(super) const MODEL_FILTER_THRESHOLD: usize = 6;

pub(in crate::composer) fn show_model_filter(count: usize) -> bool {
    count > MODEL_FILTER_THRESHOLD
}

/// Speed, quality and cost from 1 to 5 for model rows, matching upstream Kettu's table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ModelRating {
    pub speed: u8,
    pub quality: u8,
    pub cost: u8,
}

fn has_word(haystack: &str, needle: &str) -> bool {
    let bytes = haystack.as_bytes();
    let nlen = needle.len();
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let idx = start + pos;
        let left_ok = idx == 0 || !bytes[idx - 1].is_ascii_alphanumeric();
        let right = idx + nlen;
        let right_ok = right >= bytes.len() || !bytes[right].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

fn has_gpt_version(haystack: &str) -> bool {
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(pos) = haystack[start..].find("gpt") {
        let mut idx = start + pos + 3;
        if idx < bytes.len() && bytes[idx] == b'-' {
            idx += 1;
        }
        if idx < bytes.len() && bytes[idx].is_ascii_digit() {
            return true;
        }
        start += pos + 1;
    }
    false
}

fn has_long_context(haystack: &str) -> bool {
    has_word(haystack, "1m") || haystack.contains("1m context") || haystack.contains("[1m]")
}

pub(crate) fn model_rating(id: &str, name: &str) -> Option<ModelRating> {
    let text = format!("{id} {name}").to_ascii_lowercase();
    let base = if text.contains("fable") {
        (1, 5, 5)
    } else if text.contains("opus") {
        (2, 5, 4)
    } else if text.contains("sonnet") {
        (4, 4, 3)
    } else if text.contains("haiku") {
        (5, 3, 1)
    } else if has_word(&text, "sol") || text.contains("-sol") {
        (2, 5, 4)
    } else if text.contains("astra") {
        (1, 5, 5)
    } else if text.contains("terra") {
        (3, 4, 3)
    } else if text.contains("luna") {
        (5, 3, 2)
    } else if text.contains("deepseek") && (text.contains("reasoner") || text.contains("r1")) {
        (2, 4, 1)
    } else if text.contains("deepseek") && (text.contains("chat") || text.contains("v3")) {
        (4, 3, 1)
    } else if text.contains("kimi") && text.contains("turbo") {
        (5, 4, 3)
    } else if text.contains("kimi") || has_word(&text, "k2") {
        (3, 4, 2)
    } else if text.contains("qwen") && text.contains("coder") {
        (4, 4, 2)
    } else if text.contains("qwen") && text.contains("max") {
        (3, 4, 2)
    } else if text.contains("glm") && (text.contains("air") || text.contains("flash")) {
        (5, 3, 1)
    } else if text.contains("glm") {
        (3, 4, 2)
    } else if (text.contains("doubao") || text.contains("seed")) && text.contains("code") {
        (4, 4, 1)
    } else if text.contains("minimax") {
        (3, 4, 1)
    } else if text.contains("codestral") || text.contains("devstral") {
        (4, 4, 1)
    } else if text.contains("mistral") {
        (4, 4, 2)
    } else if text.contains("mimo")
        || text.contains("flash")
        || text.contains("lite")
        || text.contains("turbo")
    {
        (5, 3, 1)
    } else if has_word(&text, "carbon") || has_word(&text, "argon") {
        (2, 5, 4)
    } else if has_word(&text, "neon") {
        (3, 4, 3)
    } else if has_word(&text, "hydrogen") {
        (5, 3, 1)
    } else if text.contains("gemini") {
        (3, 5, 3)
    } else if text.contains("nano") {
        (5, 2, 1)
    } else if text.contains("mini") {
        (5, 3, 1)
    } else if text.contains("deepseek") {
        (3, 4, 1)
    } else if text.contains("qwen") || text.contains("qwq") {
        (3, 4, 2)
    } else if text.contains("grok") && text.contains("fast") {
        (5, 4, 1)
    } else if text.contains("grok") {
        (3, 4, 3)
    } else if text.contains("gpt-oss") || text.contains("gptoss") {
        (4, 3, 1)
    } else if text.contains("codex") {
        (3, 4, 3)
    } else if has_gpt_version(&text) {
        (3, 5, 4)
    } else if ["o1", "o3", "o4", "o5"].iter().any(|w| has_word(&text, w)) {
        (2, 5, 4)
    } else {
        return None;
    };
    let long = has_long_context(&text);
    Some(ModelRating {
        speed: base.0,
        quality: base.1,
        cost: (base.2 + u8::from(long)).min(5),
    })
}

/// Split a trailing qualifier (`· ...` or `(...)`) into title + subtitle like upstream `splitQualifier`.
pub(crate) fn split_qualifier(name: &str) -> (&str, Option<&str>) {
    let trimmed = name.trim();
    if trimmed.to_ascii_lowercase().starts_with("default") {
        return (trimmed, None);
    }
    let bytes = trimmed.as_bytes();
    for (idx, ch) in trimmed.char_indices() {
        if (ch == '·' || ch == '(') && idx > 0 && bytes[idx - 1].is_ascii_whitespace() {
            let main = trimmed[..idx].trim_end();
            if main.is_empty() {
                break;
            }
            let rest = trimmed[idx..].trim();
            let rest = rest.strip_prefix('·').map_or(rest, str::trim);
            let rest = rest
                .strip_prefix('(')
                .and_then(|s| s.strip_suffix(')'))
                .map_or(rest, str::trim);
            if rest.is_empty() {
                return (main, None);
            }
            return (main, Some(rest));
        }
    }
    (trimmed, None)
}

/// Resolve a model's vendor mark so multi-vendor harnesses show each model's own icon.
pub(crate) fn model_mark(id: &str, name: &str, fallback_agent: &str) -> &'static str {
    let text = format!("{id} {name}").to_ascii_lowercase();
    if text.contains("claude")
        || text.contains("opus")
        || text.contains("sonnet")
        || text.contains("haiku")
        || text.contains("fable")
    {
        return "ClaudeMark";
    }
    if text.contains("codex")
        || has_gpt_version(&text)
        || text.contains("astra")
        || has_word(&text, "sol")
        || text.contains("-sol")
        || text.contains("terra")
        || text.contains("luna")
        || ["o1", "o3", "o4", "o5"].iter().any(|w| has_word(&text, w))
    {
        return "CodexMark";
    }
    if text.contains("gemini")
        || text.contains("antigravity")
        || has_word(&text, "carbon")
        || has_word(&text, "neon")
        || has_word(&text, "hydrogen")
        || has_word(&text, "argon")
        || text.contains("orchestrator")
    {
        return if fallback_agent.split('~').next() == Some("gemini") {
            mark("gemini")
        } else {
            "AntigravityMark"
        };
    }
    if text.contains("opencode") {
        return "OpenCodeMark";
    }
    if text.contains("devin") {
        return "DevinMark";
    }
    mark(fallback_agent)
}

/// Partition model indices into visible primary rows and overflow "More models" rows.
pub(in crate::composer) fn partition_models(
    total: usize,
    selected: Option<usize>,
    max_main: usize,
) -> (Vec<usize>, Vec<usize>) {
    let cap = max_main.max(1);
    if total <= cap {
        return ((0..total).collect(), Vec::new());
    }
    let mut main: Vec<usize> = (0..cap).collect();
    if let Some(sel) = selected
        && sel >= cap
        && sel < total
    {
        main[cap - 1] = sel;
    }
    let more = (0..total).filter(|i| !main.contains(i)).collect();
    (main, more)
}

pub(super) fn model_display_name(choice: &Choice) -> &str {
    if choice.id.starts_with("kettu-provider:")
        && let Some((_, display)) = choice.name.split_once(" · ")
    {
        return display;
    }
    options::provider_model_path(&choice.name).unwrap_or(&choice.name)
}

/// Provider entries use the workflow catalog's "provider · display name" label.
pub(super) fn draft_model_label(choice: &Choice) -> (&str, Option<String>) {
    if let Some(encoded) = choice.id.strip_prefix("kettu-provider:")
        && let Some((_, model)) = encoded.split_once('/')
        && let Some((source, display)) = choice.name.split_once(" · ")
    {
        let (name, qualifier) = split_qualifier(display);
        let detail = match qualifier {
            Some(sub) => format!("{sub} · via {source}"),
            None if model != display => format!("{source} · {model}"),
            None => source.to_owned(),
        };
        return (name, Some(detail));
    }
    let (name, sub) = split_qualifier(&choice.name);
    (name, sub.map(str::to_owned))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct RectF {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl RectF {
    pub(super) const fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub(super) fn width(self) -> f32 {
        (self.right - self.left).max(0.)
    }

    pub(super) fn height(self) -> f32 {
        (self.bottom - self.top).max(0.)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PickerSide {
    Above,
    Below,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FlyoutSide {
    Right,
    Left,
    Inside,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct FlyoutLayout {
    pub side: FlyoutSide,
    pub width: f32,
    pub max_list_height: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PickerContext {
    pub viewport_w: f32,
    pub viewport_h: f32,
    pub canvas: RectF,
    pub composer_width: f32,
    pub is_draft: bool,
    pub trigger: Option<RectF>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PickerPlacement {
    pub layout: PickerLayout,
    pub left: f32,
    pub top: f32,
    pub side: PickerSide,
    pub flyout: FlyoutLayout,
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
    #[cfg(test)]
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
            row_height: if compact { 36. } else { 40. },
            compact,
        }
    }

    pub(super) fn place(ctx: PickerContext) -> PickerPlacement {
        const H_MARGIN: f32 = 8.;
        const V_MARGIN: f32 = 4.;
        const TRIGGER_GAP: f32 = 6.;
        const PREFERRED_W: f32 = 420.;
        const MIN_W: f32 = 248.;
        const PREFERRED_H: f32 = 386.;
        const MIN_H: f32 = 220.;
        const MIN_NO_OVERLAP_H: f32 = 180.;
        const FLYOUT_PREF_W: f32 = 260.;
        const FLYOUT_MIN_OUTSIDE_W: f32 = 220.;
        const FLYOUT_GAP: f32 = 6.;

        let canvas_left = ctx.canvas.left.max(0.);
        let canvas_right = if ctx.canvas.right > canvas_left {
            ctx.canvas.right
        } else if ctx.viewport_w > 0. {
            (ctx.viewport_w - H_MARGIN).max(canvas_left)
        } else {
            canvas_left + ctx.composer_width.max(PREFERRED_W)
        };
        let canvas_top = ctx.canvas.top.max(0.);
        let canvas_bottom = if ctx.canvas.bottom > canvas_top {
            ctx.canvas.bottom
        } else if ctx.viewport_h > 0. {
            (ctx.viewport_h - H_MARGIN).max(canvas_top)
        } else {
            canvas_top + 600.
        };
        let canvas = RectF::new(canvas_left, canvas_top, canvas_right, canvas_bottom);

        let safe_left = canvas_left + H_MARGIN;
        let safe_right = (canvas_right - H_MARGIN).max(safe_left);
        let safe_top = canvas_top + V_MARGIN;
        let safe_bottom = (canvas_bottom - V_MARGIN).max(safe_top);
        let safe_w = safe_right - safe_left;
        let safe_h = safe_bottom - safe_top;

        let trigger = ctx
            .trigger
            .filter(|r| {
                r.width() > 0.
                    && r.height() > 0.
                    && r.left >= canvas_left - 24.
                    && r.right <= canvas_right + 24.
                    && r.top >= canvas_top - 8.
                    && r.bottom <= canvas_bottom + 8.
            })
            .unwrap_or_else(|| estimate_trigger(&ctx, canvas));

        let width = if safe_w >= MIN_W {
            safe_w.min(PREFERRED_W).floor()
        } else if safe_w > 0. {
            let max_vp = if ctx.viewport_w > 0. {
                (ctx.viewport_w - H_MARGIN * 2.).max(180.)
            } else {
                MIN_W
            };
            safe_w.max(180.0_f32.min(safe_w)).min(max_vp).floor()
        } else {
            MIN_W
        };
        let max_left = (safe_right - width).max(safe_left);
        let left = (trigger.right - width).clamp(safe_left, max_left).floor();

        let room_above = (trigger.top - TRIGGER_GAP - safe_top).max(0.);
        let room_below = (safe_bottom - (trigger.bottom + TRIGGER_GAP)).max(0.);
        let side = if room_above >= PREFERRED_H || room_above >= room_below {
            PickerSide::Above
        } else {
            PickerSide::Below
        };
        let chosen_room = match side {
            PickerSide::Above => room_above,
            PickerSide::Below => room_below,
        };

        let (height, top) = if chosen_room >= MIN_NO_OVERLAP_H {
            let h = chosen_room.min(PREFERRED_H).floor();
            let y = match side {
                PickerSide::Above => trigger.top - TRIGGER_GAP - h,
                PickerSide::Below => trigger.bottom + TRIGGER_GAP,
            };
            (
                h,
                y.clamp(safe_top, (safe_bottom - h).max(safe_top)).floor(),
            )
        } else {
            let floor_h = 140.0_f32.min(safe_h);
            let h = safe_h.min(MIN_H).max(floor_h).floor();
            let y = match side {
                PickerSide::Above => safe_top,
                PickerSide::Below => (safe_bottom - h).max(safe_top),
            };
            (h, y.floor())
        };

        let narrow_rail = width < 300.;
        let compact = width < 330. || height < 290.;
        let layout = Self {
            width,
            height,
            rail_width: if narrow_rail { 42. } else { 48. },
            slot_size: if narrow_rail { 32. } else { 36. },
            mark_size: if narrow_rail { 16. } else { 18. },
            row_height: if compact || height < 350. { 36. } else { 40. },
            compact,
        };

        let right_room = safe_right - (left + width + FLYOUT_GAP);
        let left_room = (left - FLYOUT_GAP) - safe_left;
        let (fly_side, fly_w) = if right_room >= FLYOUT_MIN_OUTSIDE_W {
            (FlyoutSide::Right, right_room.min(FLYOUT_PREF_W).floor())
        } else if left_room >= FLYOUT_MIN_OUTSIDE_W {
            (FlyoutSide::Left, left_room.min(FLYOUT_PREF_W).floor())
        } else {
            let inside_w = (width - layout.rail_width - 12.)
                .clamp(168., FLYOUT_PREF_W)
                .floor();
            (FlyoutSide::Inside, inside_w)
        };
        let flyout = FlyoutLayout {
            side: fly_side,
            width: fly_w,
            max_list_height: (height - 84.).clamp(96., 240.).floor(),
        };

        PickerPlacement {
            layout,
            left,
            top,
            side,
            flyout,
        }
    }

    pub(super) fn show_bars(self) -> bool {
        !self.compact && self.width >= 364.
    }

    pub(super) fn main_model_cap(self, settings_rows: usize) -> usize {
        // Header, footer, More, borders and settings padding. A two-line row
        // needs both line heights (18 + 16) plus 4px of padding on each edge.
        let available = self.height - 110. - settings_rows as f32 * 32.;
        ((available / self.row_height.max(42.)).floor() as usize).clamp(1, 6)
    }
}

fn estimate_trigger(ctx: &PickerContext, canvas: RectF) -> RectF {
    let cw = ctx.composer_width.clamp(220., canvas.width().max(220.));
    let inner_w = (canvas.width() - 14.).max(cw);
    let composer_right = canvas.left + ((inner_w - cw) * 0.5).max(0.) + cw;
    let right = (composer_right - 42.).clamp(
        canvas.left + 80.,
        (canvas.right - 8.).max(canvas.left + 80.),
    );
    let left = (right - 140.).max(canvas.left + 8.);
    let (top, bottom) = if ctx.is_draft {
        let stage_top = canvas.top + 52.;
        let stage_h = (canvas.height() - 52.).max(1.);
        let top_pad = (ctx.viewport_h * 0.22 - 8.)
            .max(56.)
            .min((stage_h - 238.).max(0.));
        let est_top = (stage_top + top_pad + 136.).clamp(
            canvas.top + 72.,
            (canvas.bottom - 90.).max(canvas.top + 72.),
        );
        (est_top, (est_top + 28.).min(canvas.bottom - 8.))
    } else {
        let est_bottom = (canvas.bottom - 62.).max(canvas.top + 100.);
        ((est_bottom - 28.).max(canvas.top + 72.), est_bottom)
    };
    RectF::new(left, top, right, bottom)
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

    pub(super) fn controls(&self) -> impl Iterator<Item = &'a Group> {
        let groups = match self {
            Self::Ready(groups) => *groups,
            _ => &[],
        };
        groups
            .iter()
            .filter(|group| group.kind.is_model_control() && !group.choices.is_empty())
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
    pub agent_id: &'a str,
    pub session_mark: &'static str,
    pub checked: Option<&'a Agent>,
    pub checking: bool,
    pub slot_error: Option<&'a str>,
    pub host_model: Option<&'a str>,
    host_origin: Option<&'a ModelOrigin>,
    pub host_effort: Option<&'a str>,
    default_effort: Option<&'a str>,
    pub live_agents: Option<&'a [Agent]>,
    pub live_error: Option<&'a str>,
    pub live_reason: Option<&'a str>,
    pub options: OptionsView<'a>,
}

pub(super) fn session_model<'a>(
    session: &'a Session,
    agent: Option<&'a Agent>,
) -> (Option<&'a str>, Option<&'a ModelOrigin>) {
    let host = session
        .host_info
        .model
        .as_deref()
        .filter(|s| !s.trim().is_empty());
    let selected = OptionsView::from_state(session.option_state())
        .group(Kind::Model)
        .and_then(selected_or_pending_choice);
    if let Some(id) = host
        && let Some(path) = options::provider_model_path(id)
    {
        // A model path can belong to several providers. Match the full ID before
        // falling back to the path while the agent catalog is still loading.
        if let Some(choice) = agent.and_then(|a| a.models.iter().find(|m| m.id == id)) {
            return (Some(model_display_name(choice)), choice.origin.as_ref());
        }
        if let Some(item) = selected
            && item.origin.as_ref().is_some_and(|o| o.upstream == path)
        {
            return (Some(&item.name), item.origin.as_ref());
        }
        return (Some(path), None);
    }
    (
        host.or_else(|| selected.map(|m| m.name.as_str())),
        selected.and_then(|m| m.origin.as_ref()),
    )
}

impl<'a> SessionSnapshot<'a> {
    pub(super) fn from_live(
        session: &'a Session,
        live: &'a Live,
        live_reason: Option<&'a str>,
    ) -> Self {
        let agent = live.agents().iter().find(|a| a.id == session.live.agent_id);
        let (host_model, host_origin) = session_model(session, agent);
        let default_effort = if session.is_draft() {
            session
                .live
                .checked
                .as_deref()
                .and_then(|a| a.models.iter().find(|m| Some(&m.id) == a.model.as_ref()))
        } else {
            agent.and_then(|a| {
                a.models
                    .iter()
                    .find(|m| Some(&m.id) == session.host_info.model.as_ref())
            })
        }
        .and_then(|m| m.default_effort.as_deref());
        Self {
            default_effort,
            is_draft: session.is_draft(),
            running: session.running,
            agent_id: session.live.agent_id.as_str(),
            session_mark: session.agent,
            checked: session.live.checked.as_deref(),
            checking: session.live.checking.is_some(),
            slot_error: session.live.error.as_deref(),
            host_model,
            host_origin,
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

    pub(super) fn active_origin(&self) -> Option<&'a ModelOrigin> {
        if self.is_draft {
            let checked = self.checked?;
            let current = checked.model.as_ref()?;
            return checked
                .models
                .iter()
                .find(|m| &m.id == current)?
                .origin
                .as_ref();
        }
        self.host_origin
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
        if matches!(self.options, OptionsView::Ready(_)) {
            return None;
        }
        self.default_effort
    }

    pub(super) fn active_speed_badge(&self) -> Option<(&'a str, SpeedTone)> {
        let group = self.options.group(Kind::Speed)?;
        let choice = match group.toggle {
            Some(false) => return None,
            Some(true) => group.choices.get(1)?,
            None => selected_or_pending_choice(group)?,
        };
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
    Accent,
    Attention,
    Danger,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct HeaderView {
    pub title: String,
    pub subtitle: Option<String>,
    pub tag_tone: HeaderTagTone,
    pub quota_tag: Option<(String, HeaderTagTone)>,
    pub locked_session: bool,
    pub can_retry_agent: bool,
}

pub(super) fn plan_header_meta(
    agent_id: &str,
    cards: Option<&[PlanCard]>,
    session_plan: Option<&UsagePlan>,
    t: Theme,
) -> (Option<String>, Option<(String, HeaderTagTone)>) {
    let harness = agent_id.split('~').next().unwrap_or(agent_id);
    if let Some(card) = cards.and_then(|list| {
        list.iter()
            .find(|c| c.agent_id == agent_id)
            .or_else(|| list.iter().find(|c| c.harness_id == harness))
    }) {
        let tier = card
            .tier
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let quota = card
            .limits
            .iter()
            .filter_map(|l| {
                let used = l.used_percent?;
                Some((l.state == "reached", used))
            })
            .max_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)))
            .and_then(|(reached, used)| format_remaining_tag(reached, used, t));
        return (tier, quota);
    }
    if let Some(plan) = session_plan {
        let quota = plan
            .limits
            .iter()
            .filter(|l| l.holding)
            .filter_map(|l| {
                let used = l.used_percent?;
                Some((l.state == "reached", used))
            })
            .max_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)))
            .and_then(|(reached, used)| format_remaining_tag(reached, used, t));
        return (None, quota);
    }
    (None, None)
}

fn format_remaining_tag(
    reached: bool,
    used_percent: f64,
    t: Theme,
) -> Option<(String, HeaderTagTone)> {
    let remaining = if reached {
        0
    } else {
        (100.0 - used_percent).round().clamp(0.0, 100.0) as u64
    };
    if !reached && remaining > 40 {
        return None;
    }
    let label = if t.zh {
        format!("剩 {remaining}%")
    } else {
        format!("{remaining}% left")
    };
    let tone = if reached || remaining == 0 {
        HeaderTagTone::Danger
    } else if remaining <= 15 {
        HeaderTagTone::Accent
    } else {
        HeaderTagTone::Muted
    };
    Some((label, tone))
}

pub(super) fn build_header(
    snap: &SessionSnapshot<'_>,
    plan_tier: Option<String>,
    quota_tag: Option<(String, HeaderTagTone)>,
    t: Theme,
) -> HeaderView {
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
            OptionsView::Ready(_) => (plan_tier, HeaderTagTone::Muted),
        };
        return HeaderView {
            title,
            subtitle,
            tag_tone,
            quota_tag,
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
            quota_tag: None,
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
            quota_tag: None,
            locked_session: false,
            can_retry_agent: false,
        };
    }
    if let Some(checked) = snap.checked {
        let has_provider = checked
            .models
            .iter()
            .any(|m| m.id.starts_with("kettu-provider:"));
        let mixed = has_provider
            && checked
                .models
                .iter()
                .any(|m| !m.id.starts_with("kettu-provider:"));
        let subtitle = plan_tier.or_else(|| {
            if mixed {
                return Some(
                    t.tr("Official · Custom providers", "官方登录 · 自定义模型网关")
                        .into(),
                );
            }
            if has_provider {
                return Some(t.tr("Custom providers", "自定义模型网关").into());
            }
            checked
                .models
                .is_empty()
                .then(|| t.tr("Ready", "就绪").into())
        });
        return HeaderView {
            title,
            subtitle,
            tag_tone: HeaderTagTone::Muted,
            quota_tag,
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
            quota_tag: None,
            locked_session: false,
            can_retry_agent: true,
        };
    }
    if snap.slot_error.is_some() {
        return HeaderView {
            title,
            subtitle: Some(t.tr("Check failed", "检查失败").into()),
            tag_tone: HeaderTagTone::Danger,
            quota_tag: None,
            locked_session: false,
            can_retry_agent: true,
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
        _ => (plan_tier, HeaderTagTone::Muted),
    };
    HeaderView {
        title,
        subtitle,
        tag_tone,
        quota_tag,
        locked_session: false,
        can_retry_agent: true,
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
                let has_settings = snap.options.controls().next().is_some();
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
    if snap.agent_id.is_empty()
        && (snap.live_agents.is_none() || snap.live_reason == Some("detecting"))
    {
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
        "max" | "xhigh" | "ultra" | "highest" | "extreme" | "persistent"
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
            mark: Some(snap.host_model.map_or(snap.session_mark, |name| {
                model_mark("", name, snap.agent_id)
            })),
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
        let detecting = (snap.live_agents.is_none() || snap.live_reason == Some("detecting"))
            && snap.live_error.is_none();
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
        let selected = checked
            .models
            .iter()
            .find(|choice| Some(&choice.id) == checked.model.as_ref());
        let label = selected
            .map(model_display_name)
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
            mark: Some(selected.map_or(icon_name, |choice| {
                model_mark(&choice.id, &choice.name, snap.agent_id)
            })),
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
            custom_model_start: None,
            modes: Vec::new(),
            model: None,
            mode: None,
        }
    }

    fn base_draft<'a>(agents: Option<&'a [Agent]>) -> SessionSnapshot<'a> {
        SessionSnapshot {
            is_draft: true,
            running: false,
            agent_id: "",
            session_mark: "ComputerTerminal01Icon",
            checked: None,
            checking: false,
            slot_error: None,
            host_model: None,
            host_origin: None,
            host_effort: None,
            default_effort: None,
            live_agents: agents,
            live_error: None,
            live_reason: None,
            options: OptionsView::Missing,
        }
    }

    #[test]
    fn cached_effort_matches_the_full_model_id_and_yields_to_session_info() {
        let mut session = Session::new(String::new(), "Test", "CodexMark", vec![]);
        session.live.bind_test_hierarchy("session", None, false);
        session.live.agent_id = "codex".into();
        let mut live = Live::default();
        live.agents = Some(
            serde_json::from_value(serde_json::json!([
                {"id":"codex","name":"Codex","state":"unchecked","modes":[],
                 "models":[{"id":"astra","name":"Astra","defaultEffort":"Medium"}]}
            ]))
            .unwrap(),
        );
        let effort = |s: &Session| {
            build_trigger(
                &SessionSnapshot::from_live(s, &live, None),
                420.,
                theme(false),
            )
            .effort
        };
        session.host_info.model = Some("kettu-provider:relay/astra".into());
        assert_eq!(effort(&session), None);
        session.host_info.model = Some("astra".into());
        assert_eq!(effort(&session).as_deref(), Some("Medium"));
        session.host_info.effort = Some("High".into());
        assert_eq!(effort(&session).as_deref(), Some("High"));
    }

    #[test]
    fn provider_session_trigger_uses_the_current_agents_catalog_before_opening() {
        let id = "kettu-provider:127-0-0-1-3425/codex/gpt-6.3-astra";
        let mut session = Session::new(String::new(), "Test", "ClaudeMark", vec![]);
        session.live.bind_test_hierarchy("session", None, false);
        session.live.agent_id = "claude-code".into();
        session.host_info.model = Some(id.into());
        let mut live = Live::default();
        let snap = SessionSnapshot::from_live(&session, &live, None);
        assert_eq!(
            build_trigger(&snap, 420., theme(true)).label,
            "codex/gpt-6.3-astra"
        );

        live.agents = Some(
            serde_json::from_value(serde_json::json!([
                {"id":"codex","name":"Codex","state":"available","modes":[],
                 "models":[{"id":id,"name":"Another agent"}]},
                {"id":"claude-code","name":"Claude Code","state":"available","modes":[],
                 "models":[
                     {"id":"kettu-provider:other/codex/gpt-6.3-astra","name":"Another provider"},
                     {"id":id,"name":"GPT-6.3 Astra",
                      "origin":{"source":"Relay","upstream":"codex/gpt-6.3-astra"}}
                 ]}
            ]))
            .unwrap(),
        );
        let snap = SessionSnapshot::from_live(&session, &live, None);
        let trigger = build_trigger(&snap, 420., theme(false));
        assert_eq!(trigger.label, "GPT-6.3 Astra");
        assert_eq!(trigger.mark, Some("CodexMark"));
        assert_eq!(snap.active_origin().unwrap().source, "Relay");
        assert_eq!(session.host_info.model.as_deref(), Some(id));
    }

    #[test]
    fn trigger_follows_the_selected_model_without_changing_the_agent_mark() {
        let mut agy = make_agent("antigravity~work", "AGY", Availability::Available);
        agy.model = Some("opus".into());
        agy.models.push(Choice {
            default_effort: None,
            id: "opus".into(),
            name: "Claude Opus".into(),
            full_access: false,
            look: None,
            origin: None,
        });
        let mut snap = base_draft(None);
        snap.agent_id = &agy.id;
        snap.checked = Some(&agy);
        snap.session_mark = mark(&agy.id);
        assert_eq!(
            build_trigger(&snap, 420., theme(true)).mark,
            Some("ClaudeMark")
        );
        snap.is_draft = false;
        snap.host_model = Some("Claude Sonnet");
        assert_eq!(
            build_trigger(&snap, 420., theme(false)).mark,
            Some("ClaudeMark")
        );
        snap.host_model = Some("Gemini Neon");
        assert_eq!(
            build_trigger(&snap, 420., theme(false)).mark,
            Some("AntigravityMark")
        );
        assert_eq!(snap.session_mark, "AntigravityMark");
        assert_eq!(
            model_mark("neon", "Gemini Neon", "gemini~work"),
            "GeminiMark"
        );
    }

    #[test]
    fn layout_clamps_for_wide_and_small_windows() {
        let wide = PickerLayout::compute(680., 1280., 800.);
        assert_eq!(wide.width, 420.);
        assert_eq!(wide.height, 386.);
        assert_eq!(wide.rail_width, 48.);
        assert!(!wide.compact);
        assert_eq!(wide.main_model_cap(2), 5);
        assert_eq!(
            PickerLayout {
                height: 369.,
                ..wide
            }
            .main_model_cap(2),
            4
        );
        assert_eq!(
            PickerLayout {
                height: 300.,
                ..wide
            }
            .main_model_cap(2),
            3
        );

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

        // Ready agents without an active selection invite choosing an agent even with No project.
        let choose_agent = base_draft(Some(&agents));
        match classify_body(&choose_agent, theme(true)) {
            BodyView::State(card) => {
                assert_eq!(card.title, "选择智能体");
                assert_eq!(card.primary_action, None);
            }
            _ => panic!("expected choose-agent state card"),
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

        let agents = [make_agent("codex", "Codex", Availability::Available)];
        let mut partial = base_draft(Some(&agents));
        partial.live_reason = Some("detecting");
        assert!(build_trigger(&partial, 500., theme(true)).loading_icon);
        assert!(matches!(
            classify_body(&partial, theme(true)),
            BodyView::Skeleton
        ));
        partial.live_reason = Some("select_agent");
        assert_eq!(
            build_trigger(&partial, 500., theme(true)).label,
            "选择智能体"
        );

        let mut checked_agent = make_agent("claude-code", "Claude Code", Availability::Available);
        checked_agent.models.push(Choice {
            default_effort: None,
            id: "opus".into(),
            name: "Claude Opus 4.6".into(),
            full_access: false,
            look: None,
            origin: None,
        });
        checked_agent.model = Some("opus".into());

        let groups = [
            Group {
                kind: Kind::Effort,
                toggle: None,
                disabled: false,
                locked: false,
                choices: vec![
                    Item {
                        name: "Medium".into(),
                        selected: false,
                        pending: false,
                        full_access: false,
                        look: None,
                        origin: None,
                    },
                    Item {
                        name: "Max".into(),
                        selected: true,
                        pending: false,
                        full_access: false,
                        look: None,
                        origin: None,
                    },
                ],
            },
            Group {
                kind: Kind::Speed,
                toggle: Some(true),
                disabled: false,
                locked: false,
                choices: vec![
                    Item {
                        name: "Standard".into(),
                        selected: false,
                        pending: false,
                        full_access: false,
                        look: None,
                        origin: None,
                    },
                    Item {
                        name: "Fast".into(),
                        selected: true,
                        pending: false,
                        full_access: false,
                        look: None,
                        origin: None,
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

    #[test]
    fn ratings_qualifiers_marks_and_partition_match_upstream() {
        assert_eq!(
            model_rating("neon", "Gemini 4 Neon"),
            Some(ModelRating {
                speed: 3,
                quality: 4,
                cost: 3
            })
        );
        assert_eq!(
            model_rating("astra", "6.3 Astra"),
            Some(ModelRating {
                speed: 1,
                quality: 5,
                cost: 5
            })
        );
        assert_eq!(
            model_rating("opus-1m", "Claude Opus 5.5 (1M context)"),
            Some(ModelRating {
                speed: 2,
                quality: 5,
                cost: 5
            })
        );
        assert_eq!(model_rating("custom", "Unknown Engine"), None);

        assert_eq!(
            split_qualifier("Orchestrator (Neon)"),
            ("Orchestrator", Some("Neon"))
        );
        assert_eq!(
            split_qualifier("GPT-6.2-Sol · Codex"),
            ("GPT-6.2-Sol", Some("Codex"))
        );
        assert_eq!(split_qualifier("Gemini 4 Neon"), ("Gemini 4 Neon", None));

        assert_eq!(
            model_mark("opus", "Claude Opus 5.5", "antigravity"),
            "ClaudeMark"
        );
        assert_eq!(
            model_mark("neon", "Gemini 4 Neon", "antigravity"),
            "AntigravityMark"
        );
        assert_eq!(model_mark("astra", "6.3 Astra", "codex"), "CodexMark");

        assert_eq!(
            partition_models(7, Some(1), 6),
            (vec![0, 1, 2, 3, 4, 5], vec![6])
        );
        assert_eq!(
            partition_models(7, Some(6), 6),
            (vec![0, 1, 2, 3, 4, 6], vec![5])
        );
        assert_eq!(partition_models(3, Some(0), 6), (vec![0, 1, 2], vec![]));

        let toggle = Group {
            kind: Kind::Speed,
            toggle: Some(true),
            disabled: false,
            locked: false,
            choices: ["标准", "快速"]
                .map(|label| Item {
                    name: label.to_string(),
                    selected: label == "快速",
                    pending: false,
                    full_access: false,
                    look: None,
                    origin: None,
                })
                .into(),
        };
        let mut draft = base_draft(None);
        let options = [toggle];
        draft.options = OptionsView::Ready(&options);
        assert_eq!(
            draft.active_speed_badge(),
            Some(("快速", SpeedTone::Accent))
        );

        let gateway = Choice {
            default_effort: None,
            id: "kettu-provider:relay/codex/gpt-6.1-terra".into(),
            name: "Relay · GPT-6.1 Terra".into(),
            full_access: false,
            look: None,
            origin: None,
        };
        assert_eq!(
            draft_model_label(&gateway),
            ("GPT-6.1 Terra", Some("Relay · codex/gpt-6.1-terra".into()))
        );
    }

    #[test]
    fn placement_stays_below_title_bar_and_clear_of_centered_draft_trigger() {
        // Windows 860x710 with BAND=40, GAP=8, 272px sidebar open.
        let canvas = RectF::new(272., 48., 852., 702.);
        let trigger = RectF::new(620., 386., 760., 414.);
        let placed = PickerLayout::place(PickerContext {
            viewport_w: 860.,
            viewport_h: 710.,
            canvas,
            composer_width: 518.,
            is_draft: true,
            trigger: Some(trigger),
        });
        assert_eq!(placed.side, PickerSide::Above);
        assert!(placed.top >= canvas.top + 4., "must stay below title bar");
        assert!(
            placed.top + placed.layout.height <= trigger.top - 6.,
            "must not cover composer trigger"
        );
        assert!(placed.left >= canvas.left + 8., "must not cross sidebar");
        assert!(placed.left + placed.layout.width <= canvas.right - 8.);
        assert_eq!(placed.layout.width, 420.);
        assert!(placed.layout.show_bars());

        // Deterministic fallback without measured trigger bounds stays safe too.
        let fallback = PickerLayout::place(PickerContext {
            viewport_w: 860.,
            viewport_h: 710.,
            canvas,
            composer_width: 518.,
            is_draft: true,
            trigger: None,
        });
        assert!(fallback.top >= canvas.top + 4.);
        assert!(fallback.left >= canvas.left + 8.);
        assert!(fallback.left + fallback.layout.width <= canvas.right - 8.);
    }

    #[test]
    fn placement_flips_below_on_short_window_when_bottom_has_more_room() {
        let canvas = RectF::new(272., 48., 852., 512.);
        let trigger = RectF::new(620., 224., 760., 252.);
        let placed = PickerLayout::place(PickerContext {
            viewport_w: 860.,
            viewport_h: 520.,
            canvas,
            composer_width: 518.,
            is_draft: true,
            trigger: Some(trigger),
        });
        assert_eq!(placed.side, PickerSide::Below);
        assert_eq!(placed.top, trigger.bottom + 6.);
        assert!(placed.top + placed.layout.height <= canvas.bottom - 4.);
        assert!(placed.top >= canvas.top + 4.);
    }

    #[test]
    fn placement_clamps_inside_narrow_canvas_without_crossing_sidebar() {
        // Narrow canvas beside an open 272px sidebar where right-aligning to trigger would spill left.
        let narrow_sheet = RectF::new(272., 48., 752., 672.);
        let trigger = RectF::new(530., 590., 660., 618.);
        let placed = PickerLayout::place(PickerContext {
            viewport_w: 760.,
            viewport_h: 680.,
            canvas: narrow_sheet,
            composer_width: 400.,
            is_draft: false,
            trigger: Some(trigger),
        });
        assert_eq!(placed.side, PickerSide::Above);
        assert_eq!(placed.left, narrow_sheet.left + 8.);
        assert!(placed.left + placed.layout.width <= narrow_sheet.right - 8.);
        assert_eq!(placed.flyout.side, FlyoutSide::Inside);
        assert!(placed.flyout.width <= placed.layout.width - placed.layout.rail_width);

        // Tight split pane (<364px popover width) folds rating bars to preserve model title room.
        let split_sheet = RectF::new(272., 48., 632., 672.);
        let split_placed = PickerLayout::place(PickerContext {
            viewport_w: 1120.,
            viewport_h: 680.,
            canvas: split_sheet,
            composer_width: 310.,
            is_draft: false,
            trigger: Some(RectF::new(450., 590., 580., 618.)),
        });
        assert_eq!(split_placed.layout.width, 344.);
        assert!(!split_placed.layout.show_bars());
        assert!(split_placed.left >= split_sheet.left + 8.);
        assert!(split_placed.left + split_placed.layout.width <= split_sheet.right - 8.);
    }

    #[test]
    fn placement_handles_more_flyout_sides_and_extreme_short_windows() {
        // Wide canvas puts More flyout beside the popover without crossing canvas edges.
        let wide = RectF::new(272., 48., 1272., 792.);
        let wide_placed = PickerLayout::place(PickerContext {
            viewport_w: 1280.,
            viewport_h: 800.,
            canvas: wide,
            composer_width: 672.,
            is_draft: false,
            trigger: Some(RectF::new(820., 700., 960., 728.)),
        });
        assert_eq!(wide_placed.layout.height, 386.);
        assert_eq!(wide_placed.flyout.side, FlyoutSide::Right);
        assert!(
            wide_placed.left + wide_placed.layout.width + 6. + wide_placed.flyout.width
                <= wide.right - 8.
        );

        // When trigger sits near the right canvas edge, More flyout switches to Left without crossing sidebar.
        let right_edge_placed = PickerLayout::place(PickerContext {
            viewport_w: 1280.,
            viewport_h: 800.,
            canvas: wide,
            composer_width: 672.,
            is_draft: false,
            trigger: Some(RectF::new(1060., 700., 1200., 728.)),
        });
        assert_eq!(right_edge_placed.flyout.side, FlyoutSide::Left);
        assert!(right_edge_placed.left - 6. - right_edge_placed.flyout.width >= wide.left + 8.);

        // Extreme tiny window stays strictly inside titlebar and window bounds.
        let tiny = RectF::new(8., 48., 292., 312.);
        let tiny_placed = PickerLayout::place(PickerContext {
            viewport_w: 300.,
            viewport_h: 320.,
            canvas: tiny,
            composer_width: 240.,
            is_draft: true,
            trigger: Some(RectF::new(120., 160., 260., 188.)),
        });
        assert!(tiny_placed.top >= tiny.top + 4.);
        assert!(tiny_placed.top + tiny_placed.layout.height <= tiny.bottom - 4.);
        assert!(tiny_placed.left >= tiny.left + 8.);
        assert!(tiny_placed.left + tiny_placed.layout.width <= tiny.right - 8.);
        assert!(tiny_placed.flyout.max_list_height <= tiny_placed.layout.height);
    }
}
