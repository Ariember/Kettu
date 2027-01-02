//! External Bot accounts (Muse, cue, dots), New Bot form popover/draft helpers,
//! role summary extraction, and handle validation mirroring upstream `@shared/external-bots`,
//! `@shared/bot-role-summary`, and `@shared/bot-handle`.

use std::collections::HashSet;

use gpui::{Div, Entity, Hsla, div, prelude::*, px};
use gpui_component::input::InputState;
use serde::Deserialize;

use super::{ApplyOutcome, BotLevel, LiveBot, LiveBotAvatar, PendingSlot};
use crate::{
    pages::kit::mix,
    sidebar::agent_mark_color,
    ui::{Theme, icon},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ExternalProvider {
    Muse,
    Cue,
    Dots,
}

impl ExternalProvider {
    // Existing cue accounts remain readable, but cannot be added here.
    pub(crate) const CONNECTABLE: [Self; 2] = [Self::Muse, Self::Dots];

    pub(crate) fn as_wire(self) -> &'static str {
        match self {
            Self::Muse => "muse",
            Self::Cue => "cue",
            Self::Dots => "dots",
        }
    }

    pub(crate) fn from_wire(raw: &str) -> Option<Self> {
        match raw {
            "muse" => Some(Self::Muse),
            "cue" => Some(Self::Cue),
            "dots" => Some(Self::Dots),
            _ => None,
        }
    }

    pub(crate) fn display_name(self) -> &'static str {
        match self {
            Self::Muse => "Muse",
            Self::Cue => "cue",
            Self::Dots => "dots",
        }
    }

    pub(crate) fn mark_name(self) -> &'static str {
        match self {
            Self::Muse => "MuseMark",
            Self::Cue => "CueMark",
            Self::Dots => "DotsMark",
        }
    }

    pub(crate) fn monogram(self) -> &'static str {
        match self {
            Self::Muse => "M",
            Self::Cue => "C",
            Self::Dots => "D",
        }
    }

    pub(crate) fn can_start_chat(self) -> bool {
        matches!(self, Self::Muse)
    }

    pub(crate) fn kind_label(self, t: Theme) -> &'static str {
        match self {
            Self::Muse => t.tr("Unofficial", "非官方连接"),
            Self::Cue => t.tr("Official API", "官方接口"),
            Self::Dots => t.tr("Experimental", "实验"),
        }
    }

    pub(crate) fn what_label(self, t: Theme) -> &'static str {
        match self {
            Self::Muse => t.tr(
                "Sign in with your browser to continue or start Muse chats",
                "在浏览器登录 Muse，继续已有对话或新建对话",
            ),
            Self::Cue => t.tr("Go on with your cue chats", "接着聊你 cue 里的对话"),
            Self::Dots => t.tr(
                "Use your local Codex sign-in for one text chat",
                "复用本机 Codex 登录，仅支持一段文字对话",
            ),
        }
    }

    pub(crate) fn account_label(self, t: Theme) -> &'static str {
        match self {
            Self::Muse => t.tr("Your Muse account", "你的 Muse 账号"),
            Self::Cue => t.tr("Your cue account", "你的 cue 账号"),
            Self::Dots => t.tr("Your ChatGPT account", "你的 ChatGPT 账号"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ExternalColor {
    Teal,
    Violet,
    Amber,
    Rose,
    Green,
    Slate,
}

impl ExternalColor {
    pub(crate) const ALL: [Self; 6] = [
        Self::Teal,
        Self::Violet,
        Self::Amber,
        Self::Rose,
        Self::Green,
        Self::Slate,
    ];

    pub(crate) fn as_wire(self) -> &'static str {
        match self {
            Self::Teal => "teal",
            Self::Violet => "violet",
            Self::Amber => "amber",
            Self::Rose => "rose",
            Self::Green => "green",
            Self::Slate => "slate",
        }
    }

    pub(crate) fn from_wire(raw: &str) -> Option<Self> {
        match raw {
            "teal" => Some(Self::Teal),
            "violet" => Some(Self::Violet),
            "amber" => Some(Self::Amber),
            "rose" => Some(Self::Rose),
            "green" => Some(Self::Green),
            "slate" => Some(Self::Slate),
            _ => None,
        }
    }

    pub(crate) fn swatch_color(self, t: Theme) -> Hsla {
        t.c(match self {
            Self::Teal => "agent-teal",
            Self::Violet => "agent-violet",
            Self::Amber => "agent-amber",
            Self::Rose => "agent-rose",
            Self::Green => "agent-green",
            Self::Slate => "agent-slate",
        })
    }

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Teal => t.tr("Teal", "青色"),
            Self::Violet => t.tr("Violet", "紫色"),
            Self::Amber => t.tr("Amber", "琥珀"),
            Self::Rose => t.tr("Rose", "玫瑰"),
            Self::Green => t.tr("Green", "绿色"),
            Self::Slate => t.tr("Slate", "岩灰"),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveBotExternalSummary {
    pub(crate) provider: String,
    #[serde(default)]
    pub(crate) color: Option<String>,
    #[serde(default)]
    pub(crate) receive_off: bool,
}

impl LiveBotExternalSummary {
    pub(crate) fn provider(&self) -> Option<ExternalProvider> {
        ExternalProvider::from_wire(&self.provider)
    }

    pub(crate) fn color(&self) -> Option<ExternalColor> {
        self.color.as_deref().and_then(ExternalColor::from_wire)
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveBotExternalState {
    #[serde(default)]
    pub(crate) state: String,
    #[serde(default)]
    pub(crate) detail: Option<String>,
    #[serde(default)]
    pub(crate) account_name: Option<String>,
    #[serde(default)]
    pub(crate) synced_at: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MuseConnectOptions {
    #[serde(default)]
    pub(crate) available: bool,
    #[serde(default)]
    pub(crate) installed: bool,
    #[serde(default)]
    pub(crate) version: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DotsConnectOptions {
    #[serde(default)]
    pub(crate) codex: String,
    #[serde(default)]
    pub(crate) email: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExternalConnectOptions {
    #[serde(default)]
    pub(crate) muse: Option<MuseConnectOptions>,
    #[serde(default)]
    pub(crate) dots: Option<DotsConnectOptions>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(tag = "phase", rename_all = "camelCase")]
pub(crate) enum ExternalConnectPhase {
    Preparing {
        #[serde(default)]
        percent: Option<u32>,
    },
    Waiting {
        #[serde(default)]
        url: Option<String>,
    },
    Checking,
    Connected {
        #[serde(rename = "botId")]
        bot_id: String,
    },
    Duplicate {
        #[serde(rename = "botId")]
        bot_id: String,
    },
    Failed {
        #[serde(default)]
        reason: String,
        #[serde(default)]
        message: String,
    },
    Cancelled,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExternalConnectState {
    pub(crate) connect_id: String,
    #[serde(flatten)]
    pub(crate) phase: ExternalConnectPhase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NewBotConnectStep {
    Choose,
    Provider(ExternalProvider),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum AvatarPickerTab {
    #[default]
    Preset,
    Monogram,
    Upload,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum GrantAccessChoice {
    #[default]
    Read,
    Write,
}

impl GrantAccessChoice {
    pub(crate) fn to_level(self) -> BotLevel {
        match self {
            Self::Read => BotLevel::Read,
            Self::Write => BotLevel::Commands,
        }
    }
}

/// Interactive popover & auto-draft state for the upstream-aligned New Bot creator.
#[derive(Clone, Debug, Default)]
pub(crate) struct NewBotUiState {
    pub(crate) name_touched: bool,
    pub(crate) description_touched: bool,
    pub(crate) syncing_description: bool,
    pub(crate) avatar_tab: AvatarPickerTab,
    pub(crate) examples_open: bool,
    pub(crate) sync_menu_open: bool,
    pub(crate) agent_picker_open: bool,
    pub(crate) agent_picker_preview: Option<String>,
    pub(crate) add_projects_open: bool,
    pub(crate) add_ssh_open: bool,
    pub(crate) grant_picker_selected: HashSet<String>,
    pub(crate) grant_picker_access: GrantAccessChoice,
    pub(crate) server_handle_error: Option<(String, String)>,
}

impl NewBotUiState {
    pub(crate) fn close_popups(&mut self) {
        self.examples_open = false;
        self.sync_menu_open = false;
        self.agent_picker_open = false;
        self.add_projects_open = false;
        self.add_ssh_open = false;
    }
}

/// Runtime state for connecting an external Bot account (`bots.externalOptions` / `bots.externalConnect`).
#[derive(Default)]
pub(crate) struct ExternalConnectRuntime {
    pub(crate) options_provider: Option<ExternalProvider>,
    pub(crate) options: Option<ExternalConnectOptions>,
    pub(crate) options_error: Option<String>,
    pub(super) options_pending: Option<(PendingSlot, ExternalProvider)>,
    pub(super) connect_pending: Option<PendingSlot>,
    pub(crate) connect_id: Option<String>,
    pub(super) sign_in: Option<ExternalSignIn>,
    pub(crate) phase: Option<ExternalConnectPhase>,
    pub(crate) error: Option<String>,
    pub(crate) color: Option<ExternalColor>,
    pub(crate) renew_bot_id: Option<String>,
    pub(super) early_phases: std::collections::HashMap<String, ExternalConnectPhase>,
    pub(super) cancelled_starts: Vec<PendingSlot>,
    pub(crate) name_input: Option<Entity<InputState>>,
    pub(crate) grant_search_input: Option<Entity<InputState>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExternalSignIn {
    MuseBrowser,
    LocalCodex,
    SeparateChatGpt,
}

impl ExternalConnectOptions {
    pub(crate) fn sign_in(
        &self,
        provider: ExternalProvider,
        another: bool,
    ) -> Option<ExternalSignIn> {
        match provider {
            ExternalProvider::Muse => self
                .muse
                .as_ref()?
                .available
                .then_some(ExternalSignIn::MuseBrowser),
            ExternalProvider::Dots => match self.dots.as_ref()?.codex.as_str() {
                "signed_in" if !another => Some(ExternalSignIn::LocalCodex),
                "signed_in" | "signed_out" => Some(ExternalSignIn::SeparateChatGpt),
                _ => None,
            },
            ExternalProvider::Cue => None,
        }
    }
}

pub(super) fn valid_sign_in_url(raw: &str) -> bool {
    url::Url::parse(raw).is_ok_and(|url| {
        url.scheme() == "https"
            && url.host_str() == Some("auth.openai.com")
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none()
    })
}

impl ExternalConnectRuntime {
    pub(super) fn receive(&mut self, state: ExternalConnectState) -> ApplyOutcome {
        // Notifications are broadcast and can beat the response to our request.
        // Wait for its ID before opening a browser or selecting any Bot.
        if self.connect_pending.is_some() {
            if self.early_phases.len() < 20 || self.early_phases.contains_key(&state.connect_id) {
                self.early_phases.insert(state.connect_id, state.phase);
            }
            return ApplyOutcome::Ignored;
        }
        if self.connect_id.as_deref() != Some(state.connect_id.as_str()) {
            return ApplyOutcome::Ignored;
        }
        self.apply_phase(state.phase)
    }

    pub(super) fn started(&mut self, id: String) -> ApplyOutcome {
        let phase = self.early_phases.remove(&id);
        self.early_phases.clear();
        self.connect_id = Some(id);
        phase.map_or(ApplyOutcome::Updated, |phase| self.apply_phase(phase))
    }

    fn apply_phase(&mut self, phase: ExternalConnectPhase) -> ApplyOutcome {
        use ExternalConnectPhase::*;
        self.error = None;
        match phase {
            Connected { bot_id } => {
                self.reset_flow();
                self.renew_bot_id = None;
                return ApplyOutcome::ExternalConnected { bot_id };
            }
            Cancelled => self.reset_flow(),
            Failed { .. } | Duplicate { .. } => {
                self.reset_flow();
                self.phase = Some(phase);
            }
            Waiting { ref url } => {
                if matches!(self.phase, Some(Waiting { .. })) {
                    return ApplyOutcome::Ignored;
                }
                match self.sign_in {
                    Some(ExternalSignIn::SeparateChatGpt)
                        if url.as_deref().is_some_and(valid_sign_in_url) =>
                    {
                        self.phase = Some(phase);
                        return ApplyOutcome::OpenExternalSignIn;
                    }
                    Some(ExternalSignIn::MuseBrowser) if url.is_none() => self.phase = Some(phase),
                    _ => {
                        let connect_id = self.connect_id.take();
                        self.reset_flow();
                        self.error = Some("invalid_response".into());
                        if let Some(connect_id) = connect_id {
                            return ApplyOutcome::CancelExternalSignIn { connect_id };
                        }
                    }
                }
            }
            other => self.phase = Some(other),
        }
        ApplyOutcome::Updated
    }

    pub(crate) fn loading_options(&self) -> bool {
        self.options_pending.is_some()
    }

    pub(crate) fn is_under_way(&self) -> bool {
        self.connect_pending.is_some()
            || matches!(
                self.phase,
                Some(
                    ExternalConnectPhase::Preparing { .. }
                        | ExternalConnectPhase::Waiting { .. }
                        | ExternalConnectPhase::Checking
                )
            )
    }

    pub(crate) fn clear_pending_for_offline(&mut self) {
        self.options_pending = None;
        self.cancelled_starts.clear();
        self.reset_flow();
    }

    pub(crate) fn reset_flow(&mut self) {
        self.connect_pending = None;
        self.early_phases.clear();
        self.connect_id = None;
        self.sign_in = None;
        self.phase = None;
        self.error = None;
    }
}

/// Whether an external Bot's avatar is still the default monogram mark for its service.
pub(crate) fn shows_external_mark(provider: ExternalProvider, avatar: &LiveBotAvatar) -> bool {
    avatar.kind == "monogram" && avatar.text.as_deref() == Some(provider.monogram())
}

/// Computes the default name for a new external Bot (`Muse`, `Muse 2`, ...).
pub(crate) fn external_bot_name(provider: ExternalProvider, taken: &[&str]) -> String {
    let base = provider.display_name();
    let used: HashSet<String> = taken.iter().map(|s| s.trim().to_lowercase()).collect();
    if !used.contains(&base.to_lowercase()) {
        return base.to_owned();
    }
    let mut n = 2usize;
    loop {
        let candidate = format!("{base} {n}");
        if !used.contains(&candidate.to_lowercase()) {
            return candidate;
        }
        n += 1;
    }
}

/// Renders an external service mark tile matching upstream `ExternalFace` / `.kxb-tile`.
pub(crate) fn render_external_face(
    provider: ExternalProvider,
    color: Option<ExternalColor>,
    away: bool,
    size_px: f32,
    t: Theme,
) -> Div {
    let radius = if size_px <= 12.0 {
        3.5
    } else {
        (size_px * 0.26).max(4.0)
    };
    let bg = match color {
        Some(c) => mix(t.c("bg-surface"), c.swatch_color(t), 0.24),
        None => t.c("bg-surface"),
    };
    let mark = provider.mark_name();
    let icon_ratio = if provider == ExternalProvider::Muse {
        0.68
    } else {
        0.60
    };
    let icon_color = if away {
        t.c("text-tertiary").opacity(0.6)
    } else {
        agent_mark_color(mark, t)
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(px(size_px))
        .h(px(size_px))
        .rounded(px(radius))
        .bg(bg)
        .border_1()
        .border_color(t.c("border-subtle"))
        .overflow_hidden()
        .child(icon(mark, (size_px * icon_ratio).round(), icon_color))
}

/// Extracts the first plain sentence from `ROLE.md` to auto-draft the Bot's description,
/// matching `@shared/bot-role-summary::roleSummary`.
pub(crate) fn role_summary(role: &str) -> String {
    for raw in role.lines() {
        let line = raw.trim();
        if line.is_empty() || is_markdown_heading(line) || is_markdown_rule(line) {
            continue;
        }
        let text = strip_leading_markers(line).trim();
        if text.is_empty() {
            continue;
        }
        let sentence = first_sentence(text);
        return sentence
            .chars()
            .take(super::MAX_DESCRIPTION_CHARS)
            .collect::<String>()
            .trim()
            .to_owned();
    }
    String::new()
}

fn is_markdown_heading(line: &str) -> bool {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    (1..=6).contains(&hashes)
        && line
            .as_bytes()
            .get(hashes)
            .is_none_or(|b| b.is_ascii_whitespace())
}

fn is_markdown_rule(line: &str) -> bool {
    let mut first: Option<char> = None;
    let mut count = 0usize;
    for ch in line.chars() {
        if ch.is_whitespace() {
            continue;
        }
        if !matches!(ch, '-' | '=' | '*' | '_') {
            return false;
        }
        match first {
            None => {
                first = Some(ch);
                count = 1;
            }
            Some(c) if c == ch => count += 1,
            _ => return false,
        }
    }
    count >= 3
}

fn strip_leading_markers(mut s: &str) -> &str {
    loop {
        let trimmed = s.trim_start();
        if let Some(rest) = trimmed.strip_prefix('>') {
            s = rest.trim_start();
            continue;
        }
        if let Some(first) = trimmed.chars().next()
            && matches!(first, '-' | '*' | '+')
            && trimmed
                .as_bytes()
                .get(1)
                .is_some_and(|b| b.is_ascii_whitespace())
        {
            s = trimmed[1..].trim_start();
            continue;
        }
        let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits > 0
            && let Some(after) = trimmed.get(digits..)
            && (after.starts_with(". ") || after.starts_with(") "))
        {
            s = after[2..].trim_start();
            continue;
        }
        return trimmed;
    }
}

fn first_sentence(text: &str) -> &str {
    for (idx, ch) in text.char_indices() {
        if matches!(ch, '。' | '．' | '!' | '?' | '！' | '？') {
            return &text[..idx + ch.len_utf8()];
        }
        if ch == '.' {
            let next_idx = idx + 1;
            if text[next_idx..].is_empty()
                || text[next_idx..]
                    .chars()
                    .next()
                    .is_some_and(char::is_whitespace)
            {
                return &text[..next_idx];
            }
        }
    }
    text
}

/// Sanitizes live `@handle` input mirroring `@shared/bot-handle::sanitizeBotHandleInput`.
pub(crate) fn sanitize_bot_handle_input(raw: &str) -> String {
    raw.trim_start_matches('@')
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-' || *c == '_')
        .take(32)
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HandleValidation {
    Ok(String),
    Invalid,
    Taken(String),
}

/// Validates handle syntax and uniqueness against currently loaded Bots.
pub(crate) fn validate_bot_handle(
    raw: &str,
    bots: &[LiveBot],
    exclude_bot_id: Option<&str>,
) -> HandleValidation {
    let normalized = raw.trim().trim_start_matches('@').to_ascii_lowercase();
    if !super::is_valid_bot_handle(&normalized) {
        return HandleValidation::Invalid;
    }
    let taken = bots.iter().any(|b| {
        exclude_bot_id != Some(b.id.as_str()) && b.handle.eq_ignore_ascii_case(&normalized)
    });
    if taken {
        HandleValidation::Taken(normalized)
    } else {
        HandleValidation::Ok(normalized)
    }
}

/// Human-readable error message for external connect failures mirroring `bots.json:external.failed`.
pub(crate) fn external_connect_failure_label(
    provider: ExternalProvider,
    reason: &str,
    message: &str,
    t: Theme,
) -> String {
    let name = provider.display_name();
    match reason {
        "signed_out" => t
            .tr(
                "You were not signed in. Try again.",
                "没有登录成功，请再试一次。",
            )
            .to_owned(),
        "wrong_key" => t
            .tr(
                "This key does not work. Check that you copied all of it.",
                "这个 key 用不了，请检查有没有复制完整。",
            )
            .to_owned(),
        "other_account" => {
            if !message.is_empty() {
                if t.zh {
                    format!("登录的是另一个账号（{message}）。要连它，请到「新建 Bot」里再连一个。")
                } else {
                    format!(
                        "That is a different account ({message}). To connect it, add it from New Bot."
                    )
                }
            } else {
                t.tr(
                    "That is a different account. To connect it, add it from New Bot.",
                    "登录的是另一个账号。要连它，请到「新建 Bot」里再连一个。",
                )
                .to_owned()
            }
        }
        "no_browser" => t
            .tr(
                "No browser that can be used was found on this computer. Install Chrome or Edge first.",
                "这台电脑上没有找到能用的浏览器，请先装好 Chrome 或 Edge。",
            )
            .to_owned(),
        "no_codex" => t
            .tr(
                "Codex is not installed on this computer. Install it, then connect.",
                "这台电脑上没有装 Codex，装好以后再连接。",
            )
            .to_owned(),
        "no_dot" => t
            .tr(
                "This ChatGPT account has no dots yet. Open it in ChatGPT first.",
                "这个 ChatGPT 账号里还没有 dots，请先在 ChatGPT 里打开它。",
            )
            .to_owned(),
        "not_for_computer" => {
            if t.zh {
                format!("这台电脑暂时不能连接 {name}。")
            } else {
                format!("{name} cannot be connected on this computer yet.")
            }
        }
        "unreachable" => {
            if t.zh {
                format!("{name} 没有回应，请过一会儿再试；还是不行，再检查网络。")
            } else {
                format!(
                    "{name} did not answer. Try again in a moment, and check your network if it still fails."
                )
            }
        }
        "unsupported_op" => t
            .tr(
                "Oinas on that computer is too old. Update it to connect an account there.",
                "那台电脑上的 Oinas 版本太旧，更新后才能连接外部账号。",
            )
            .to_owned(),
        _ => {
            if message.is_empty() {
                t.tr("Could not connect.", "没有连上。").to_owned()
            } else if t.zh {
                format!("没有连上：{message}")
            } else {
                format!("Not connected: {message}")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_picker_limits_new_accounts_and_preserves_saved_cue() {
        assert_eq!(
            ExternalProvider::CONNECTABLE,
            [ExternalProvider::Muse, ExternalProvider::Dots]
        );
        assert_eq!(
            ExternalProvider::from_wire("cue"),
            Some(ExternalProvider::Cue)
        );
    }

    #[test]
    fn external_sign_in_uses_only_a_confirmed_local_chatgpt_session() {
        use ExternalSignIn::*;
        let options = |codex: &str| ExternalConnectOptions {
            dots: Some(DotsConnectOptions {
                codex: codex.into(),
                email: None,
            }),
            muse: Some(MuseConnectOptions {
                available: true,
                ..Default::default()
            }),
        };
        let dots = ExternalProvider::Dots;
        assert_eq!(options("signed_in").sign_in(dots, false), Some(LocalCodex));
        assert_eq!(
            options("signed_in").sign_in(dots, true),
            Some(SeparateChatGpt)
        );
        assert_eq!(
            options("signed_out").sign_in(dots, false),
            Some(SeparateChatGpt)
        );
        for status in ["missing", "", "unexpected"] {
            assert_eq!(options(status).sign_in(dots, true), None);
        }
        assert_eq!(
            options("missing").sign_in(ExternalProvider::Muse, false),
            Some(MuseBrowser)
        );
        assert_eq!(
            options("signed_in").sign_in(ExternalProvider::Cue, false),
            None
        );
    }

    #[test]
    fn role_summary_skips_headings_rules_and_keeps_first_sentence() {
        let role =
            "# Role\n---\n\n- Coordinates feature branches. Never force-pushes.\n- Second bullet";
        assert_eq!(role_summary(role), "Coordinates feature branches.");

        let zh = "## 职责\n你是我的研发管家。把需求拆解为边界清晰的工作会话。";
        assert_eq!(role_summary(zh), "你是我的研发管家。");

        // Versions with dots do not split mid-sentence.
        assert_eq!(
            role_summary("Maintains Node 22.14 builds."),
            "Maintains Node 22.14 builds."
        );
    }

    #[test]
    fn external_bot_name_increments_cleanly() {
        assert_eq!(external_bot_name(ExternalProvider::Muse, &[]), "Muse");
        assert_eq!(
            external_bot_name(ExternalProvider::Muse, &["Muse"]),
            "Muse 2"
        );
        assert_eq!(
            external_bot_name(ExternalProvider::Muse, &["muse", "Muse 2"]),
            "Muse 3"
        );
    }

    #[test]
    fn sanitize_handle_strips_at_and_invalid_chars() {
        assert_eq!(sanitize_bot_handle_input("@Dev_Bot!"), "dev_bot");
        assert_eq!(sanitize_bot_handle_input("  "), "");
    }
}
