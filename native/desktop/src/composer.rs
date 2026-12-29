mod archived;
mod artifact_picker;
pub(crate) use artifact_picker::artifact_uri;
pub(crate) mod attachments;
pub(crate) use attachments::{ImagePreview, Submission};
mod bot_mentions;
mod branch;
mod builtin_commands;
mod cache_notice;
mod collaboration;
mod completions;
mod custom_models;
pub(crate) mod draft_quotes;
mod file_drop;
mod github_refs;
pub(crate) mod host_mentions;
mod input_history;
use input_history::HistoryAction;
pub(crate) use input_history::contains_secret_like;
pub(crate) mod inter_session_queue;
mod lightbox;
mod live;
pub(crate) mod mentions;
mod model_line;
mod models;
mod motion;
mod panes;
mod place;
pub(crate) mod plugin_actions;
mod projects;
mod resize;
mod send;
pub(crate) mod stash;
mod tray;
pub(crate) mod usage;
pub(crate) use usage::token_count as format_live_tokens;
mod workflow;
pub(crate) mod worktree;

use std::path::{Path, PathBuf};

use gpui::{
    Anchor, App, BoxShadow, ClipboardEntry, ClipboardItem, Context, CursorStyle, Div, Entity,
    EntityInputHandler, FontWeight, Hsla, MouseButton, MouseDownEvent, ObjectFit,
    PathPromptOptions, Pixels, Point, Role, SharedString, Stateful, Subscription, Window, anchored,
    deferred, div, point, prelude::*, px, rgba,
};
use gpui_component::{
    Sizable as _,
    input::{
        Copy, Cut, Enter, Escape, IndentInline, Input, InputEvent, InputState, MoveDown, MoveLeft,
        MoveRight, MoveUp, OutdentInline, Rope, Textarea, TextareaState,
    },
    tooltip::Tooltip,
};

use crate::{
    Message, Page, Pane, Workbench,
    ui::{
        Theme, col, icon,
        motion::{Fill, GlideFill},
        row, test_target,
    },
};

pub(crate) const ATTACHMENT_LIMIT: usize = 20;
/// Upstream `PASTED_TEXT_CHARS` (`src/shared/attachments.ts`): pastes strictly longer than
/// 10,000 UTF-16 code units become a `"Pasted text N"` attachment; shorter pastes stay inline.
const PASTED_TEXT_CHARS: usize = 10_000;

pub(super) fn should_attach_pasted_text(text: &str) -> bool {
    text.encode_utf16().count() > PASTED_TEXT_CHARS
}

/// Upstream `pastedImages` rule: spreadsheet copies include both cells as text (`\t`/`\n`)
/// and a bitmap preview; prefer the text instead of attaching a picture.
pub(super) fn should_ignore_clipboard_images_for_text(text: Option<&str>) -> bool {
    text.is_some_and(|t| t.contains('\t') || t.contains('\n'))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum PermissionMode {
    #[default]
    AskBeforeEdits,
    AcceptEdits,
    PlanOnly,
    Auto,
    FullAccess,
}

impl PermissionMode {
    const ALL: [Self; 5] = [
        Self::AskBeforeEdits,
        Self::AcceptEdits,
        Self::PlanOnly,
        Self::Auto,
        Self::FullAccess,
    ];

    fn look(self) -> crate::host::live::ModeLook {
        match self {
            Self::AskBeforeEdits => crate::host::live::ModeLook::Asks,
            Self::AcceptEdits => crate::host::live::ModeLook::Edits,
            Self::PlanOnly => crate::host::live::ModeLook::Plan,
            Self::Auto => crate::host::live::ModeLook::Auto,
            Self::FullAccess => crate::host::live::ModeLook::Full,
        }
    }

    fn label(self, t: Theme) -> &'static str {
        match self {
            Self::AskBeforeEdits => t.tr("Ask before edits", "编辑前询问"),
            Self::AcceptEdits => t.tr("Accept edits", "接受编辑"),
            Self::PlanOnly => t.tr("Plan only", "仅计划"),
            Self::Auto => t.tr("Auto", "自动"),
            Self::FullAccess => t.tr("Full access", "完全访问"),
        }
    }

    // Shift+Tab cycles non-destructive modes and never lands on Full access unexpectedly.
    fn cycle_safe(self) -> Self {
        match self {
            Self::AskBeforeEdits => Self::AcceptEdits,
            Self::AcceptEdits => Self::PlanOnly,
            Self::PlanOnly => Self::Auto,
            Self::Auto | Self::FullAccess => Self::AskBeforeEdits,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EffortLevel {
    Low,
    Medium,
    High,
    Max,
}

impl EffortLevel {
    const ALL: [Self; 4] = [Self::Low, Self::Medium, Self::High, Self::Max];

    fn button_label(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
            Self::Max => "Max",
        }
    }

    fn menu_label(self, t: Theme) -> &'static str {
        match self {
            Self::Low => t.tr("Low", "低"),
            Self::Medium => t.tr("Medium", "中"),
            Self::High => t.tr("High", "高"),
            Self::Max => t.tr("Max", "极高"),
        }
    }

    fn cycle(self) -> Self {
        match self {
            Self::Low => Self::Medium,
            Self::Medium => Self::High,
            Self::High => Self::Max,
            Self::Max => Self::Low,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LaunchMode {
    #[default]
    Chat,
    Workflow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ModelChoice {
    agent_mark: &'static str,
    agent_name: &'static str,
    name: &'static str,
    desc_en: &'static str,
    desc_zh: &'static str,
}

const MODELS: [ModelChoice; 7] = [
    ModelChoice {
        agent_mark: "ClaudeMark",
        agent_name: "Claude Code",
        name: "Claude Opus 5.5 · Devin",
        desc_en: "For hard design, broad changes and careful review",
        desc_zh: "适用于复杂架构设计、跨模块改动与严谨审阅",
    },
    ModelChoice {
        agent_mark: "ClaudeMark",
        agent_name: "Claude Code",
        name: "Claude Opus 4.6",
        desc_en: "Deep reasoning and multi-file edits",
        desc_zh: "深度推理与跨文件编辑",
    },
    ModelChoice {
        agent_mark: "ClaudeMark",
        agent_name: "Claude Code",
        name: "Claude Sonnet 4.6",
        desc_en: "Fast everyday coding and review decks",
        desc_zh: "快速日常编码与演示文稿",
    },
    ModelChoice {
        agent_mark: "ClaudeMark",
        agent_name: "Claude Code",
        name: "Claude Haiku 4.5",
        desc_en: "Instant lightweight answers",
        desc_zh: "轻量极速问答",
    },
    ModelChoice {
        agent_mark: "CodexMark",
        agent_name: "Codex",
        name: "GPT-5.3 Codex",
        desc_en: "Terminal coding and test execution",
        desc_zh: "终端代码重构与测试验证",
    },
    ModelChoice {
        agent_mark: "CodexMark",
        agent_name: "Codex",
        name: "GPT-5.4",
        desc_en: "Architecture analysis and edge cases",
        desc_zh: "架构推演与边界条件分析",
    },
    ModelChoice {
        agent_mark: "OpenCodeMark",
        agent_name: "OpenCode",
        name: "DeepSeek R1",
        desc_en: "Open-weights reasoning model",
        desc_zh: "开源长思维链推理模型",
    },
];

fn default_model_index(agent: &str, is_new_session: bool) -> usize {
    match agent {
        "CodexMark" => 4,
        "OpenCodeMark" => 6,
        _ if is_new_session => 0,
        _ => 1,
    }
}

fn default_effort(is_new_session: bool) -> EffortLevel {
    if is_new_session {
        EffortLevel::Medium
    } else {
        EffortLevel::High
    }
}

fn agent_mark_color(mark: &str, t: Theme) -> Hsla {
    match mark {
        "ClaudeMark" => t.c("brand-claude"),
        "CodexMark" => t.c("brand-codex-2"),
        "AntigravityMark" => t.c("brand-antigravity-blue"),
        crate::session::FAKE_AGENT => {
            if t.dark {
                gpui::white()
            } else {
                gpui::black()
            }
        }
        _ => t.c("composer-ink"),
    }
}

fn host_attachment_notice(t: Theme, hosted: bool, items: &[Attachment]) -> Option<&'static str> {
    // Only a long paste carries its actual content over the text-only preview protocol.
    (hosted
        && items
            .iter()
            .any(|item| !matches!(item.kind, AttachmentKind::Text { .. })))
    .then_some(t.tr(
        "This host accepts text only. Remove file attachments to send. Your draft was kept.",
        "当前主机仅接收文本。请移除非文本附件后发送，已保留草稿。",
    ))
}

fn host_controls_notice(t: Theme) -> &'static str {
    t.tr(
        "The test host reports its model and permissions. Changing them is unavailable in this preview.",
        "此预览只能查看测试主机上报的模型和权限，暂不支持修改。",
    )
}

fn reply_placeholder(
    t: Theme,
    waiting: bool,
    running: bool,
    delivery: send::Delivery,
    stop_hint: Option<&str>,
    armed: bool,
) -> SharedString {
    if waiting {
        return t.tr("Waiting for your approval", "等待你的授权").into();
    }
    if !running {
        return t.tr("Reply…", "回复…").into();
    }
    if armed && stop_hint.is_some() {
        return t.tr("Press Esc again to stop", "再按一次 Esc 停止").into();
    }
    let prompt = match delivery {
        send::Delivery::Queue => t.tr("Queue a message", "排队一条消息"),
        send::Delivery::Steer => t.tr("Send into this turn", "立即发送一条消息"),
        send::Delivery::QuickReply => t.tr("Send for a quick reply", "插话并先快速回复"),
    };
    match stop_hint {
        Some(keys) if t.zh => format!("{prompt} · {keys} 停止").into(),
        Some(keys) => format!("{prompt} · {keys} stops").into(),
        None => prompt.into(),
    }
}

fn send_immediately(waiting: bool, queue: bool, alternate: bool) -> bool {
    // A queued reply can wait behind a review, but never interrupt it.
    !waiting && (!queue ^ alternate)
}

fn host_os_mark() -> &'static str {
    if cfg!(target_os = "macos") {
        "AppleMark"
    } else if cfg!(target_os = "linux") {
        "LinuxMark"
    } else {
        "WindowsMark"
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum AttachmentKind {
    File,
    Folder,
    Image,
    Selected(attachments::Selection),
    HostHeld(attachments::HostAttachment),
    Text { content: String },
    Artifact,
    LiveArtifact(artifact_picker::ArtifactRef),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Attachment {
    id: u64,
    name: String,
    detail: String,
    kind: AttachmentKind,
    preview: Option<attachments::ImagePreview>,
}

#[derive(Default)]
struct SessionComposerState {
    permission: PermissionMode,
    effort: Option<EffortLevel>,
    launch_mode: LaunchMode,
    model_override: Option<usize>,
    attachments: Vec<Attachment>,
    quotes: draft_quotes::SessionQuotes,
    selecting: Option<u64>,
    returned: std::collections::VecDeque<attachments::ReturnedDraft>,
    dismissed_suggestion: Option<String>,
}

impl SessionComposerState {
    fn suggested_reply<'a>(
        &self,
        session: &'a crate::session::Session,
        theme: Theme,
        hosted: bool,
        enabled: bool,
        input_empty: bool,
    ) -> Option<&'a str> {
        if !enabled
            || !input_empty
            || self.launch_mode == LaunchMode::Workflow
            || !self.attachments.is_empty()
            || !self.quotes.is_empty()
            || self.selecting.is_some()
            || !self.returned.is_empty()
            || session.messages.is_empty()
            || session.archived
            || session.running
            || session.waiting
            || session.queue.has_messages()
        {
            return None;
        }
        let dismissed = self.dismissed_suggestion.as_deref();
        if hosted {
            return session
                .host_info
                .suggestion
                .as_deref()
                .filter(|text| !text.trim().is_empty() && Some(*text) != dismissed);
        }
        let (en, zh) = session.suggestion?;
        // A language change does not create a new demo suggestion.
        (dismissed != Some(en) && dismissed != Some(zh)).then(|| theme.tr(en, zh))
    }
}

fn suggestion_preview(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct OpenedLocalProject {
    name: String,
    path: PathBuf,
    files: Vec<String>,
    git: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ProjectChoice {
    key: String,
    label: String,
    git: bool,
    missing: bool,
    pinned_at: Option<u64>,
}

fn project_folder_mark(git: bool, t: Theme) -> Div {
    row().size(px(16.)).justify_center().flex_shrink_0().child(
        div()
            .relative()
            .size(px(16.))
            .flex_shrink_0()
            .child(icon("FolderMark", 16., t.c("project-folder-tab")))
            .child(
                row()
                    .absolute()
                    .left(px(1.35))
                    .top(px(6.0))
                    .w(px(13.3))
                    .h(px(7.35))
                    .rounded_t(px(1.75))
                    .rounded_b(px(2.4))
                    .bg(t.c("project-folder-body"))
                    .justify_center()
                    .when(git, |body| {
                        body.child(icon("GitBranchIcon", 7.5, t.c("primary-foreground")))
                    }),
            ),
    )
}

fn filter_project_choices(choices: Vec<ProjectChoice>, query: &str) -> Vec<ProjectChoice> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return choices;
    }
    choices
        .into_iter()
        .filter(|choice| {
            let haystack = format!("{} {}", choice.label, choice.key).to_lowercase();
            words.iter().all(|word| haystack.contains(word))
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ComposerMenu {
    Add,
    Stash,
    Artifact,
    Permission,
    Collaboration,
    Model,
    Host,
    Project,
    Worktree,
    Context,
    Workflow,
    Slash,
    Mention,
    GithubRef,
    PluginActions,
    PluginStatus,
    Branch,
    Send,
}

impl ComposerMenu {
    pub(crate) fn is_agent_option(self) -> bool {
        matches!(self, Self::Model | Self::Permission | Self::Collaboration)
    }
}

struct SlashSpec {
    command: &'static str,
    source: &'static str,
    desc_en: &'static str,
    desc_zh: &'static str,
}

const SLASH_COMMANDS: [SlashSpec; 5] = [
    SlashSpec {
        command: "/compact",
        source: "Kettu",
        desc_en: "Summarize earlier turns to free context window",
        desc_zh: "压缩早期对话记录以释放上下文空间",
    },
    SlashSpec {
        command: "/review",
        source: "Claude",
        desc_en: "Review uncommitted changes and edge cases",
        desc_zh: "审阅当前未提交改动与边界情况",
    },
    SlashSpec {
        command: "/plan",
        source: "Kettu",
        desc_en: "Draft an implementation plan before editing",
        desc_zh: "在修改代码前先拟定分步执行计划",
    },
    SlashSpec {
        command: "/deck",
        source: "Kettu",
        desc_en: "Open the side slide deck panel",
        desc_zh: "打开侧栏演示文稿面板",
    },
    SlashSpec {
        command: "/clear",
        source: "Kettu",
        desc_en: "Clear current composer draft and attachments",
        desc_zh: "清空当前草稿与已添加附件",
    },
];

fn project_files(project: &str) -> &'static [&'static str] {
    match project {
        "notes-api" => &[
            "tests/notes.test.ts",
            "src/rate-limiter.ts",
            "src/routes/notes.ts",
            "README.md",
        ],
        "habit-tracker" => &[
            "src/report.ts",
            "src/calendar.ts",
            "src/streaks.ts",
            "tests/streaks.test.ts",
            "README.md",
        ],
        _ => &[],
    }
}

const SIDE_PADDING: f32 = 10.;
const COMPACT_TRAY_WIDTH: f32 = 364.;

fn toolbar_button_radius() -> f32 {
    crate::settings::themes::radius("button-radius-sm", 7.)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StartTray {
    show_host_label: bool,
    show_project_label: bool,
    show_mode_labels: bool,
    compact: bool,
}

fn start_tray(width: f32, remote: bool, has_worktree: bool) -> StartTray {
    // Keep the start screen's breakpoints relative to the full composer.
    StartTray {
        show_host_label: width >= if remote { 494. } else { 594. },
        show_project_label: width >= 314.,
        show_mode_labels: width >= if has_worktree { 514. } else { 414. },
        compact: width < COMPACT_TRAY_WIDTH,
    }
}

fn permission_label_width(width: f32, stash_space: f32, scale: f32) -> Option<f32> {
    // Leave the model trigger 118px even when the stash grows to two buttons.
    // The remaining fixed widths are card padding, Add, group gaps and Send.
    let room =
        width - (2. * SIDE_PADDING + 28. + 4. + 8. + 4. + 2. + 28. * scale + 118.) - stash_space;
    (width > 330. && room >= 96.).then_some((width * 0.36).min(room))
}

fn middle_truncate(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars || max_chars < 5 {
        return text.to_owned();
    }
    let keep = max_chars - 1;
    let head_len = keep.div_ceil(2);
    let tail_len = keep - head_len;
    let head: String = text.chars().take(head_len).collect();
    let tail: String = text.chars().skip(count - tail_len).collect();
    format!("{head}…{tail}")
}

pub(crate) fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if (bytes as f64) < MB {
        format!("{:.1} KB", bytes as f64 / KB)
    } else if (bytes as f64) < GB {
        format!("{:.1} MB", bytes as f64 / MB)
    } else {
        format!("{:.1} GB", bytes as f64 / GB)
    }
}

fn is_image_extension(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".webp", ".gif", ".svg", ".bmp"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

fn active_slash_query(text: &str) -> Option<&str> {
    crate::commands_live::active_slash_token(text).map(|(_, query)| query)
}

#[cfg(test)]
fn active_mention_query(text: &str) -> Option<(usize, &str)> {
    mentions::mention_at(text, text.len()).map(|span| (span.start, span.query))
}

// Textarea uses shell-faint (42% ink) for its placeholder. The chat composer
// has a quieter --ui-ccc-hint (36% ink) in both themes.
const HINT_OPACITY: f32 = 0.36 / 0.42;

fn outer_composer_shadow(t: Theme) -> Vec<BoxShadow> {
    let ink = t.c("canvas-ink");
    // GPUI paints the card and tray hairlines on top of each other.
    let border = t.c("composer-border");
    let mut shadows = vec![BoxShadow::new(px(0.), px(0.), border).spread_radius(px(0.5))];
    if !t.dark {
        shadows.push(
            BoxShadow::new(px(0.), px(1.), ink.opacity(0.1))
                .blur_radius(px(0.5))
                .spread_radius(px(-1.)),
        );
    }
    shadows.push(
        BoxShadow::new(px(0.), px(1.), ink.opacity(if t.dark { 0.4 } else { 0.05 }))
            .blur_radius(px(1.)),
    );
    shadows
}

fn write_card_shadow(t: Theme) -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.), px(0.), t.c("composer-border").opacity(0.5)).spread_radius(px(0.5)),
        BoxShadow::new(px(0.), px(1.), t.c("canvas-ink").opacity(0.04)).blur_radius(px(1.)),
    ]
}

fn popover_shadow(t: Theme) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: t.c("shell-scrim"),
        offset: point(px(0.), px(10.)),
        blur_radius: px(26.),
        spread_radius: px(-8.),
        inset: false,
    }]
}

pub(crate) fn normalize_canonical_path(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    if let Some(raw) = path.to_str() {
        if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{unc}"));
        }
        if let Some(stripped) = raw.strip_prefix(r"\\?\") {
            return PathBuf::from(stripped);
        }
    }
    path
}

fn same_canonical_path(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    } else {
        a == b
    }
}

fn resolve_local_project_name(
    canonical: &Path,
    base_name: &str,
    parent_name: Option<&str>,
    existing_locals: &[OpenedLocalProject],
    session_projects: &[&str],
    demo: bool,
) -> String {
    if let Some(existing) = existing_locals
        .iter()
        .find(|p| same_canonical_path(&p.path, canonical))
    {
        return existing.name.clone();
    }

    let is_taken = |candidate: &str| -> bool {
        let lower = candidate.to_lowercase();
        if demo && matches!(lower.as_str(), "habit-tracker" | "notes-api") {
            return true;
        }
        if existing_locals
            .iter()
            .any(|p| p.name.to_lowercase() == lower)
        {
            return true;
        }
        session_projects
            .iter()
            .any(|p| !p.is_empty() && p.to_lowercase() == lower)
    };

    if !is_taken(base_name) {
        return base_name.to_owned();
    }

    let seed = match parent_name.filter(|p| !p.is_empty()) {
        Some(parent) => {
            let qualified = format!("{parent}/{base_name}");
            if !is_taken(&qualified) {
                return qualified;
            }
            qualified
        }
        None => base_name.to_owned(),
    };

    let mut suffix = 2usize;
    loop {
        let candidate = format!("{seed} ({suffix})");
        if !is_taken(&candidate) {
            return candidate;
        }
        suffix += 1;
    }
}

fn inset_ring(border: Hsla) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: border,
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(1.),
        inset: true,
    }]
}

fn menu_item(
    id: &'static str,
    icon_name: &'static str,
    label: &'static str,
    shortcut: Option<&'static str>,
    enabled: bool,
    t: Theme,
) -> Stateful<Div> {
    row()
        .id(id)
        .role(Role::MenuItem)
        .aria_label(label)
        .h(px(32.))
        .px(px(8.))
        .gap(px(8.))
        .rounded(px(6.))
        .justify_between()
        .when(enabled, |d| {
            d.cursor_pointer()
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| {
                    s.bg(t.c("bg-selected"))
                        .shadow(inset_ring(t.c("focus-ring-color")))
                })
                .hover(|s| s.bg(t.c("bg-selected")))
                .active(|s| s.bg(t.c("composer-chip-hover")))
        })
        .when(!enabled, |d| d.opacity(0.45))
        .child(
            row()
                .gap(px(8.))
                .min_w_0()
                .child(icon(icon_name, 15., t.c("text-secondary")))
                .child(div().text_size(px(t.ui)).truncate().child(label)),
        )
        .when_some(shortcut, |d, key| {
            d.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(key),
            )
        })
}

struct PermissionRow {
    key: &'static str,
    idx: usize,
    label: String,
    look: crate::host::live::ModeLook,
    selected: bool,
    highlighted: bool,
    pending: bool,
    disabled: bool,
}

fn permission_menu_header(t: Theme, show_cycle_hint: bool) -> Div {
    let cycle_hint = if cfg!(target_os = "macos") {
        t.tr("⇧ ⇥ cycles modes", "⇧ ⇥ 切换模式")
    } else {
        t.tr("Shift Tab cycles modes", "Shift Tab 切换模式")
    };
    row()
        .px(px(10.))
        .pt(px(6.))
        .pb(px(6.))
        .justify_between()
        .items_center()
        .gap(px(12.))
        .child(
            div()
                .text_size(px(12.))
                .text_color(t.c("text-tertiary"))
                .child(t.tr("Permission mode", "权限模式")),
        )
        .when(show_cycle_hint, |d| {
            d.child(
                div()
                    .flex_shrink_0()
                    .text_size(px(11.5))
                    .text_color(t.c("composer-faint"))
                    .child(cycle_hint),
            )
        })
}

fn permission_alert_divider(t: Theme) -> Div {
    div()
        .mx(px(4.))
        .my(px(4.))
        .h(px(1.))
        .flex_shrink_0()
        .bg(t.c("composer-line"))
}

fn permission_menu_row(t: Theme, spec: PermissionRow) -> Stateful<Div> {
    let alert = spec.look.is_alert();
    let icon_color = if alert {
        t.c("danger")
    } else {
        t.c("icon-default")
    };
    let label_color = if alert {
        t.c("danger")
    } else if spec.selected {
        t.c("composer-strong")
    } else {
        t.c("composer-ink")
    };
    let hover_bg = if spec.selected {
        t.c("bg-selected")
    } else {
        t.c("bg-hover")
    };
    row()
        .id((spec.key, spec.idx))
        .h(px(34.))
        .flex_shrink_0()
        .px(px(10.))
        .gap(px(10.))
        .rounded(px(8.))
        .items_center()
        .aria_label(SharedString::new(spec.label.clone()))
        .when(spec.selected, |d| d.bg(t.c("bg-selected")))
        .when(!spec.selected && spec.highlighted, |d| {
            d.bg(t.c("bg-hover"))
        })
        .when(spec.disabled, |d| d.role(gpui::Role::Group).opacity(0.45))
        .when(!spec.disabled, |d| {
            d.cursor_pointer()
                .role(gpui::Role::Button)
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                .hover(move |s| s.bg(hover_bg))
        })
        .child(icon(spec.look.icon_name(), 16., icon_color))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .text_size(px(t.ui))
                .when(spec.selected, |d| {
                    d.font_weight(crate::ui::text_medium(&spec.label))
                })
                .text_color(label_color)
                .child(spec.label),
        )
        .when(spec.pending, |d| {
            d.child(
                div()
                    .flex_shrink_0()
                    .text_size(px(11.))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Queued", "待切换")),
            )
        })
        .when(spec.selected, |d| {
            d.child(icon("Tick02Icon", 15., t.c("composer-ink")))
        })
        .when(!spec.selected && !spec.disabled && spec.idx < 9, |d| {
            d.child(
                div()
                    .w(px(16.))
                    .flex_shrink_0()
                    .text_center()
                    .text_size(px(11.5))
                    .text_color(t.c("composer-faint"))
                    .child(format!("{}", spec.idx + 1)),
            )
        })
}

pub(crate) struct Composer {
    input: Entity<TextareaState>,
    // GPUI exposes the preedit in text() but emits Change only on commit.
    // Keep a cheap rope snapshot so switching panes also restores replaced selections.
    committed: Rope,
    editor_rows: usize,
    resize: resize::State,
    send_press: send::SendPress,
    pub(crate) queue_fan: crate::queue::Fan,
    wf_search: Entity<InputState>,
    project_search: Entity<InputState>,
    project_search_reset: bool,
    project_for_workflow: bool,
    project_highlight: Option<String>,
    pinned_project_scroll: gpui::UniformListScrollHandle,
    project_scroll: gpui::UniformListScrollHandle,
    artifact_search: Entity<InputState>,
    artifact_search_reset: bool,
    last_project: Option<String>,
    model_picker: models::Picker,
    stash_menu: stash::Menu,
    drafts: panes::Drafts,
    quote_clipboard: draft_quotes::QuoteClipboard,
    local_projects: Vec<OpenedLocalProject>,
    wf_selections: Vec<(String, Option<workflow::WorkflowSelection>)>,
    wf_recent_ids: Vec<String>,
    wf_pref_review: bool,
    wf_pref_parallel: bool,
    next_attachment_id: u64,
    attachment_copies: Vec<std::sync::Weak<[u8]>>,
    pub(crate) attachment_sync: attachments::host_sync::AttachmentSyncState,
    pub(crate) lightbox: Option<lightbox::ImageLightbox>,
    pub(crate) open_menu: Option<ComposerMenu>,
    branch_position: Point<Pixels>,
    mode_highlight: Option<usize>,
    pub(crate) worktree: worktree::State,
    cache_notice: cache_notice::State,
    usage: usage::State,
    input_history: input_history::InputHistory,
    highlight: completions::Highlight,
    mention_target: Option<completions::MentionTarget>,
    mention_browse: Option<completions::MentionBrowse>,
    computer_browse: Option<(usize, usize)>,
    mention_restore: Option<String>,
    mention_applying: Option<String>,
    hash_picker: github_refs::HashPickerState,
    bot_handoff: bot_mentions::State,
    dismissed_at: Option<(ComposerMenu, Point<Pixels>)>,
    _subscriptions: Vec<Subscription>,
}

impl Composer {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Workbench>) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 8)
                .submit_on_enter(true)
                .indent_with_tab(false)
        });
        let wf_search = cx.new(|cx| InputState::new(window, cx).placeholder("Search workflows…"));
        let project_search = cx.new(|cx| InputState::new(window, cx));
        let artifact_search = cx.new(|cx| InputState::new(window, cx));
        let model_picker = models::Picker::new(window, cx);
        let worktree = worktree::State::new(window, cx);

        let input_sub = cx.subscribe_in(
            &input,
            window,
            |this: &mut Workbench, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    if !input.read(cx).is_composing() {
                        this.composer.committed = input.read(cx).text().clone();
                        let text = this.composer.committed.to_string();
                        if !this.composer.input_history.consume_apply(&text) {
                            this.composer.input_history.clear();
                            if !this.composer.consume_mention_apply(&text) {
                                this.sync_composer_inline_menus(&text, window, cx);
                            }
                        }
                        this.note_live_draft_edited(this.active, cx);
                        this.on_composer_draft_changed(this.active, &text, cx);
                    }
                    this.redraw_composer(cx);
                }
                InputEvent::PressEnter { secondary, shift } => {
                    if input.read(cx).is_composing()
                        || !*secondary && (*shift || !this.settings.send_with_enter)
                    {
                        return;
                    }
                    let alternate = *secondary && this.settings.send_with_enter;
                    this.composer_submit(alternate, window, cx);
                }
                InputEvent::Blur => {
                    this.dismiss_inline_menu();
                    this.close_hash_ref_menu_quiet();
                    cx.notify();
                }
                InputEvent::Focus => {
                    cx.notify();
                }
            },
        );

        let wf_search_sub =
            cx.subscribe_in(&wf_search, window, |_, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });

        let project_search_sub = cx.subscribe_in(
            &project_search,
            window,
            |this: &mut Workbench, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change if this.composer.open_menu == Some(ComposerMenu::Project) => {
                    this.composer.project_highlight = None;
                    this.composer
                        .pinned_project_scroll
                        .scroll_to_item(0, gpui::ScrollStrategy::Top);
                    this.composer
                        .project_scroll
                        .scroll_to_item(0, gpui::ScrollStrategy::Top);
                    cx.notify();
                }
                InputEvent::PressEnter { .. }
                    if this.composer.open_menu == Some(ComposerMenu::Project)
                        && !input.read(cx).is_composing() =>
                {
                    this.accept_project_search(window, cx);
                }
                _ => {}
            },
        );

        let artifact_search_sub = cx.subscribe_in(
            &artifact_search,
            window,
            |this: &mut Workbench, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change)
                    && this.composer.open_menu == Some(ComposerMenu::Artifact)
                {
                    cx.notify();
                }
            },
        );

        Self {
            input,
            committed: Rope::default(),
            editor_rows: 8,
            resize: resize::State::default(),
            send_press: send::SendPress::default(),
            queue_fan: crate::queue::Fan::new(window, cx),
            wf_search,
            project_search,
            project_search_reset: false,
            project_for_workflow: false,
            project_highlight: None,
            pinned_project_scroll: gpui::UniformListScrollHandle::new(),
            project_scroll: gpui::UniformListScrollHandle::new(),
            artifact_search,
            artifact_search_reset: false,
            last_project: None,
            model_picker,
            stash_menu: stash::Menu::new(cx),
            drafts: panes::Drafts::default(),
            quote_clipboard: draft_quotes::QuoteClipboard::default(),
            local_projects: Vec::new(),
            wf_selections: Vec::new(),
            wf_recent_ids: Vec::new(),
            wf_pref_review: true,
            wf_pref_parallel: true,
            next_attachment_id: 1,
            attachment_copies: Vec::new(),
            attachment_sync: attachments::host_sync::AttachmentSyncState::default(),
            lightbox: None,
            open_menu: None,
            branch_position: Point::default(),
            mode_highlight: None,
            worktree,
            cache_notice: cache_notice::State::default(),
            usage: usage::State::default(),
            input_history: input_history::InputHistory::default(),
            highlight: completions::Highlight::default(),
            mention_target: None,
            mention_browse: None,
            computer_browse: None,
            mention_restore: None,
            mention_applying: None,
            hash_picker: github_refs::HashPickerState::default(),
            bot_handoff: bot_mentions::State::default(),
            dismissed_at: None,
            _subscriptions: vec![
                input_sub,
                wf_search_sub,
                project_search_sub,
                artifact_search_sub,
            ],
        }
    }

    pub(crate) fn value(&self, cx: &App) -> String {
        let input = self.input.read(cx);
        if input.is_composing() {
            self.committed.to_string()
        } else {
            input.text().to_string()
        }
    }

    /// Returns the current UTF-8 byte selection range clamped to valid char boundaries.
    pub(crate) fn selected_range(&self, cx: &App) -> std::ops::Range<usize> {
        let text = self.value(cx);
        let raw = self.input.read(cx).selected_range();
        mentions::clamp_selection(&text, raw)
    }

    pub(crate) fn set_submit_on_enter(&self, send: bool, cx: &mut Context<Workbench>) {
        self.input
            .update(cx, |state, cx| state.set_submit_on_enter(send, cx));
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn simulate_preedit(
        &self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) {
        self.input.update(cx, |state, cx| {
            let end = text.encode_utf16().count();
            EntityInputHandler::replace_and_mark_text_in_range(
                state,
                None,
                text,
                Some(end..end),
                window,
                cx,
            );
        });
    }

    /// Review shortcuts must leave drafts, preedit and open menus alone.
    pub(crate) fn has_pending_input(&self, cx: &App) -> bool {
        self.is_composing(cx)
            || self.has_draft_content(cx)
            || self.drafts.current.selecting.is_some()
            || self.open_menu.is_some()
    }

    pub(crate) fn has_draft_content(&self, cx: &App) -> bool {
        self.input.read(cx).text().len() > 0
            || !self.drafts.current.attachments.is_empty()
            || !self.drafts.current.quotes.is_empty()
    }

    pub(crate) fn collapse_quote_preview(&mut self) -> bool {
        self.drafts.current.quotes.collapse_preview()
    }

    pub(crate) fn has_quote_preview_open(&self) -> bool {
        self.drafts.current.quotes.is_preview_open()
    }

    pub(crate) fn clear_session_quotes(&mut self, active: usize, index: usize) {
        self.drafts.get_mut(active, index).quotes.clear();
    }

    pub(crate) fn persisted_draft_quotes(
        &self,
        active: usize,
        id: usize,
    ) -> Vec<draft_quotes::DraftQuote> {
        self.drafts
            .get(active, id)
            .map(|state| state.quotes.items().to_vec())
            .unwrap_or_default()
    }

    pub(crate) fn restore_persisted_draft_quotes(
        &mut self,
        active: usize,
        id: usize,
        quotes: Vec<draft_quotes::DraftQuote>,
    ) -> bool {
        if quotes.is_empty() {
            return false;
        }
        let state = self.drafts.get_mut(active, id);
        if !state.quotes.is_empty() {
            return false;
        }
        state.quotes.restore(quotes);
        true
    }

    pub(crate) fn is_composing(&self, cx: &App) -> bool {
        self.input.read(cx).is_composing()
    }

    pub(crate) fn reset_launch_mode(&mut self) {
        self.drafts.current.launch_mode = LaunchMode::Chat;
    }

    pub(crate) fn disable_workflows(&mut self) {
        self.drafts.disable_workflows();
        if self.open_menu == Some(ComposerMenu::Workflow) {
            self.open_menu = None;
        }
    }

    pub(crate) fn reset_inline_highlight(&mut self) {
        self.highlight.reset();
        self.hash_picker.reset_highlight();
    }

    pub(crate) fn remembered_project(&self) -> Option<String> {
        self.last_project.clone()
    }

    pub(crate) fn set_remembered_project(&mut self, project: Option<String>) {
        self.last_project = project;
    }

    pub(crate) fn set_value(
        &mut self,
        text: String,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) {
        let end = text.len();
        self.set_value_with_selection(text, end..end, window, cx);
    }

    pub(super) fn clear_mention_browse(&mut self) {
        self.mention_browse = None;
        self.computer_browse = None;
        self.mention_restore = None;
        self.mention_applying = None;
    }

    fn consume_mention_apply(&mut self, text: &str) -> bool {
        let matched = self.mention_applying.as_deref() == Some(text);
        self.mention_applying = None;
        matched
    }

    pub(super) fn replace_draft_preserving_menu(
        &mut self,
        text: String,
        selection: std::ops::Range<usize>,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) {
        self.input_history.clear();
        self.mention_applying = Some(text.clone());
        self.committed = self.input.update(cx, |state, cx| {
            state.set_value(text, window, cx);
            let current = state.text().to_string();
            let clamped = mentions::clamp_selection(&current, selection);
            if clamped != (0..0) {
                state.set_selected_range(clamped, cx);
            }
            state.text().clone()
        });
    }

    pub(crate) fn set_value_with_selection(
        &mut self,
        text: String,
        selection: std::ops::Range<usize>,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) {
        self.open_menu = None;
        self.clear_mention_browse();
        self.hash_picker.clear_dismissed();
        self.hash_picker.reset_highlight();
        self.input_history.clear();
        self.committed = self.input.update(cx, |state, cx| {
            state.set_value(text, window, cx);
            let current = state.text().to_string();
            let clamped = mentions::clamp_selection(&current, selection);
            if clamped != (0..0) {
                state.set_selected_range(clamped, cx);
            }
            state.text().clone()
        });
    }

    pub(crate) fn focus(&self, window: &mut Window, cx: &mut Context<Workbench>) {
        self.input.update(cx, |state, cx| {
            state.focus(window, cx);
        });
    }

    pub(crate) fn switch_session(&mut self, from: usize, to: usize) {
        if from != to {
            self.resize.cancel_drag();
            self.queue_fan.reset();
        }
        self.open_menu = None;
        self.send_press = send::SendPress::default();
        self.input_history.clear();
        self.mention_target = None;
        self.clear_mention_browse();
        self.hash_picker.reset();
        self.dismissed_at = None;
        self.drafts.current.quotes.collapse_preview();
        self.drafts.switch(from, to);
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn has_selected_file(&self, path: &str) -> bool {
        self.drafts.current.attachments.iter().any(|attachment| {
            attachment
                .selection()
                .is_some_and(|item| !item.folder() && item.location() == path)
        })
    }

    fn alloc_attachment_id(&mut self) -> u64 {
        let id = self.next_attachment_id;
        self.next_attachment_id += 1;
        id
    }
}

impl Workbench {
    fn is_new_session(&self) -> bool {
        self.sessions
            .get(self.active)
            .is_none_or(crate::Session::is_draft)
    }

    pub(crate) fn session_agent_model(&self, index: usize) -> (&'static str, String, String) {
        if let Some(live) = &self.live {
            return self.live_model(index, live);
        }
        let model_override = self
            .composer
            .drafts
            .get(self.active, index)
            .and_then(|s| s.model_override);
        let (_, model) = self.session_model(index, model_override);
        let label = self.sessions[index]
            .host_info
            .model
            .as_deref()
            .filter(|label| self.host.is_some() && !label.trim().is_empty())
            .unwrap_or(model.name);
        (
            model.agent_mark,
            model.agent_name.to_owned(),
            label.to_owned(),
        )
    }

    fn active_model(&self) -> (usize, ModelChoice) {
        self.session_model(self.active, self.composer.drafts.current.model_override)
    }

    fn session_model(&self, index: usize, model_override: Option<usize>) -> (usize, ModelChoice) {
        if self.host.is_some() {
            return (
                0,
                ModelChoice {
                    agent_mark: crate::session::FAKE_AGENT,
                    agent_name: "Fake agent",
                    name: self.theme.tr("Fake · Test host", "Fake · 测试主机"),
                    desc_en: "Isolated test agent",
                    desc_zh: "隔离测试智能体",
                },
            );
        }
        if let Some(idx) = model_override {
            let safe = idx.min(MODELS.len() - 1);
            return (safe, MODELS[safe]);
        }
        let session = &self.sessions[index];
        let idx = default_model_index(session.agent, session.messages.is_empty());
        (idx, MODELS[idx])
    }

    fn active_effort(&self) -> EffortLevel {
        self.composer
            .drafts
            .current
            .effort
            .unwrap_or_else(|| default_effort(self.is_new_session()))
    }

    pub(crate) fn active_suggestion(&self, cx: &App) -> Option<&str> {
        self.composer.drafts.current.suggested_reply(
            self.sessions.get(self.active)?,
            self.theme,
            self.host.is_some(),
            self.settings.prompt_suggestions,
            !self.composer.has_pending_input(cx),
        )
    }

    fn take_suggestion(
        &mut self,
        index: usize,
        expected: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(text) = self.active_suggestion(cx) else {
            return false;
        };
        // A split focus change or host update may have replaced the clicked suggestion.
        if self.active != index || expected.is_some_and(|preview| preview != text) {
            return false;
        }
        let text = SharedString::new(text);
        self.composer.committed = self.composer.input.update(cx, |state, cx| {
            state.insert(text, window, cx);
            state.focus(window, cx);
            state.text().clone()
        });
        cx.notify();
        true
    }

    fn project_choices(&self) -> Vec<ProjectChoice> {
        if let Some(live) = &self.live {
            let mut projects: Vec<_> = live
                .projects
                .iter()
                .filter(|p| !p.path.trim().is_empty())
                .map(|p| ProjectChoice {
                    key: p.path.clone(),
                    label: p.name.clone(),
                    git: p.git,
                    missing: p.missing,
                    pinned_at: p.pinned_at(),
                })
                .collect();
            projects::order(
                &mut projects,
                &self.sidebar.projects.meta.no_project.pinned_project_order,
            );
            return projects;
        }
        let mut out: Vec<ProjectChoice> = Vec::new();
        let pins = &self.sidebar.pinned_projects;
        for session in &self.sessions {
            if !session.project.is_empty() && !out.iter().any(|p| p.key == session.project) {
                let git = self
                    .composer
                    .local_projects
                    .iter()
                    .find(|p| p.name == session.project)
                    .map_or(self.demo, |p| p.git);
                out.push(ProjectChoice {
                    key: session.project.clone(),
                    label: session.project.clone(),
                    git,
                    missing: false,
                    pinned_at: pins
                        .iter()
                        .position(|key| key == &session.project)
                        .map(|i| i as u64),
                });
            }
        }
        for local in &self.composer.local_projects {
            if !local.name.is_empty() && !out.iter().any(|p| p.key == local.name) {
                out.push(ProjectChoice {
                    key: local.name.clone(),
                    label: local.name.clone(),
                    git: local.git,
                    missing: false,
                    pinned_at: pins
                        .iter()
                        .position(|key| key == &local.name)
                        .map(|i| i as u64),
                });
            }
        }
        projects::order(&mut out, pins);
        out
    }

    fn project_is_git(&self, key: &str) -> bool {
        if key.is_empty() {
            return false;
        }
        if let Some(live) = &self.live {
            return live.project(key).is_some_and(|p| p.git);
        }
        self.composer
            .local_projects
            .iter()
            .find(|p| p.name == key)
            .map_or(self.demo, |p| p.git)
    }

    fn project_search_composing(&self, cx: &App) -> bool {
        self.composer.open_menu == Some(ComposerMenu::Project)
            && self.composer.project_search.read(cx).is_composing()
    }

    fn prepare_project_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.composer.project_search_reset {
            return;
        }
        self.composer.project_search_reset = false;
        self.composer.project_highlight = None;
        self.composer.pinned_project_scroll = gpui::UniformListScrollHandle::new();
        self.composer.project_scroll = gpui::UniformListScrollHandle::new();
        let placeholder = self.theme.tr("Search projects…", "搜索项目…");
        self.composer.project_search.update(cx, |state, cx| {
            state.set_placeholder(placeholder, window, cx);
            if state.text().len() > 0 {
                state.set_value("", window, cx);
            }
            state.focus(window, cx);
        });
    }

    fn apply_project_choice(
        &mut self,
        chosen: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let workflow = std::mem::take(&mut self.composer.project_for_workflow)
            && chosen.as_deref().is_some_and(|key| !key.trim().is_empty());
        self.composer.open_menu = None;
        if self.live.is_some() {
            self.select_live_project(chosen.unwrap_or_default(), window, cx);
            if workflow {
                self.select_workflow_mode(cx);
            }
            return;
        }
        let chosen = chosen.filter(|p| !p.trim().is_empty());
        self.remember_live_project(chosen.clone(), cx);
        if let Some(session) = self.sessions.get_mut(self.active)
            && session.messages.is_empty()
        {
            match chosen {
                Some(project) => session.project = project,
                None => {
                    session.project.clear();
                    self.composer.drafts.current.launch_mode = LaunchMode::Chat;
                }
            }
            if workflow {
                self.select_workflow_mode(cx);
            }
            self.composer.focus(window, cx);
            cx.notify();
        } else {
            self.new_session(chosen, window, cx);
        }
    }

    fn step_project_search(&mut self, down: bool, window: &Window, cx: &mut Context<Self>) -> bool {
        use gpui::Focusable;
        if self.composer.open_menu != Some(ComposerMenu::Project)
            || self.project_search_composing(cx)
            || !self
                .composer
                .project_search
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        {
            return false;
        }
        cx.stop_propagation();
        let query = self.composer.project_search.read(cx).text().to_string();
        let projects = filter_project_choices(self.project_choices(), &query);
        let Some(next) = projects::step(
            &projects,
            self.composer.project_highlight.as_deref(),
            !query.trim().is_empty(),
            down,
        ) else {
            return true;
        };
        self.composer.project_highlight = Some(projects[next].key.clone());
        let pinned = projects.partition_point(|project| project.pinned_at.is_some());
        if next < pinned {
            self.composer
                .pinned_project_scroll
                .scroll_to_item(next, gpui::ScrollStrategy::Nearest);
        } else {
            self.composer
                .project_scroll
                .scroll_to_item(next - pinned, gpui::ScrollStrategy::Nearest);
        }
        cx.notify();
        true
    }

    fn accept_project_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.composer.project_search.read(cx).text().to_string();
        let mut projects = filter_project_choices(self.project_choices(), &query)
            .into_iter()
            .filter(|project| !project.missing);
        let chosen = match self.composer.project_highlight.as_deref() {
            // Do not silently pick a different folder when the host list refreshed.
            Some(key) => projects.find(|project| project.key == key),
            None if !query.trim().is_empty() => projects.next(),
            None => None,
        };
        if let Some(project) = chosen {
            self.apply_project_choice(Some(project.key), window, cx);
        } else if self.composer.project_highlight.is_none()
            && !query.trim().is_empty()
            && projects::matches_no_project(&query, self.theme.tr("No project", "无项目"))
        {
            self.apply_project_choice(None, window, cx);
        }
    }

    fn preview_mention_candidates(&self) -> Vec<(String, String)> {
        let project = self
            .sessions
            .get(self.active)
            .map_or("", |s| s.project.as_str());
        let scope = if project.is_empty() {
            "workspace"
        } else {
            project
        };
        if let Some(local) = self
            .composer
            .local_projects
            .iter()
            .find(|p| p.name == project)
        {
            return local
                .files
                .iter()
                .map(|file| (file.clone(), scope.to_owned()))
                .collect();
        }
        if !self.demo {
            return Vec::new();
        }
        project_files(project)
            .iter()
            .map(|file| ((*file).to_owned(), scope.to_owned()))
            .collect()
    }

    pub(crate) fn toggle_composer_menu(
        &mut self,
        kind: ComposerMenu,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if let Some(reason) = self.locked_controls(kind) {
            self.notice(reason, cx);
            return;
        }
        if self.composer.dismissed_at.take() == Some((kind, pos)) {
            return;
        }
        if self.live.is_some()
            && kind.is_agent_option()
            && self.composer.open_menu != Some(kind)
            && !self.is_new_session()
        {
            self.load_options(cx);
        }
        if kind == ComposerMenu::Context {
            self.composer.usage.show_details = false;
            if self.composer.open_menu != Some(kind) {
                self.load_context(cx);
            }
        }
        self.composer.open_menu = (self.composer.open_menu != Some(kind)).then_some(kind);
        self.composer.mode_highlight = None;
        if self.composer.open_menu == Some(ComposerMenu::Stash) {
            self.composer.stash_menu.reset();
        }
        if self.composer.open_menu == Some(ComposerMenu::Project) {
            self.composer.project_search_reset = true;
            self.composer.project_for_workflow = false;
        }
        if self.composer.open_menu == Some(ComposerMenu::Worktree) {
            self.composer.worktree.reset_for_open();
        }
        if kind == ComposerMenu::Model {
            self.composer.model_picker.reset();
            if self.live.is_some() {
                self.sessions[self.active].live.preview = None;
                self.check_initial_agent(cx);
            }
        }
        cx.notify();
    }

    fn apply_slash_command(
        &mut self,
        command: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        self.composer.open_menu = None;
        if self.live.is_some() {
            // Live mode never runs demo commands or shows isolated-mode notices.
            self.composer.set_value(format!("{command} "), window, cx);
            self.composer.focus(window, cx);
            cx.notify();
            return;
        }
        match command {
            "/clear" => {
                self.composer.drafts.current.selecting = None;
                self.composer.drafts.current.attachments.clear();
                self.composer.drafts.current.quotes.clear();
                self.composer.set_value(String::new(), window, cx);
                self.notice(t.tr("Draft cleared", "已清空当前草稿"), cx);
            }
            "/deck" => {
                self.composer.set_value(String::new(), window, cx);
                if self
                    .sessions
                    .get(self.active)
                    .is_some_and(|s| s.messages.contains(&Message::Deck))
                {
                    self.show_pane(Some(Pane::Deck), cx);
                } else {
                    self.navigate(Page::Artifacts, window, cx);
                }
            }
            "/compact" => {
                self.composer.set_value(String::new(), window, cx);
                self.notice(
                    t.tr(
                        "Isolated mode: context compaction requires an agent-host connection.",
                        "隔离预览模式：上下文压缩需要接入 agent-host 主机。",
                    ),
                    cx,
                );
            }
            other => {
                self.composer.set_value(format!("{other} "), window, cx);
                self.composer.focus(window, cx);
            }
        }
        cx.notify();
    }

    fn insert_trigger_sign(&mut self, sign: char, window: &mut Window, cx: &mut Context<Self>) {
        if self.composer.is_composing(cx) {
            return;
        }
        self.composer.open_menu = None;
        self.composer.input_history.clear();
        let current = self.composer.value(cx);
        let selection = self.composer.input.read(cx).selected_range();
        let (updated, caret) = mentions::insert_sign_at(&current, selection, sign);
        self.composer.committed = self.composer.input.update(cx, |state, cx| {
            state.set_value(updated, window, cx);
            let now = state.text().to_string();
            let pos = mentions::clamp_char_boundary(&now, caret);
            state.set_selected_range(pos..pos, cx);
            state.focus(window, cx);
            state.text().clone()
        });
        let updated = self.composer.value(cx);
        self.sync_composer_inline_menus(&updated, window, cx);
        cx.notify();
    }

    fn composer_inline_open(&self, cx: &App) -> bool {
        self.inline_open(cx) || self.hash_ref_inline_open(cx)
    }

    fn sync_composer_inline_menus(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_inline_trigger_menu(text, window, cx);
        if matches!(
            self.composer.open_menu,
            Some(ComposerMenu::Slash | ComposerMenu::Mention)
        ) {
            return;
        }
        if self.sync_hash_ref_menu(text, window, cx) {
            self.composer.open_menu = Some(ComposerMenu::GithubRef);
        } else if self.composer.open_menu == Some(ComposerMenu::GithubRef) {
            self.composer.open_menu = None;
            self.composer.hash_picker.reset_highlight();
        }
    }

    pub(crate) fn insert_live_file_mention(
        &mut self,
        request: mentions::FileMentionRequest<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.live.is_none()
            || self.page != Page::Chat
            || self.active != request.session
            || self.onboarding.is_some()
            || self.overlay.is_some()
            || self.composer.is_composing(cx)
        {
            return false;
        }
        let Some(session) = self.sessions.get(self.active) else {
            return false;
        };
        if session.archived || session.workspace_folder() != Some(request.workspace) {
            return false;
        }
        if !self.live.as_ref().is_some_and(|live| {
            live.error.is_none()
                && live
                    .projects
                    .iter()
                    .any(|p| !p.missing && p.path == session.project)
        }) {
            return false;
        }
        let Some(token) =
            mentions::format_mention_token(request.path, request.folder, request.lines)
        else {
            return false;
        };
        let current = self.composer.value(cx);
        let selection = self.composer.input.read(cx).selected_range();
        let (updated, caret) = mentions::insert_reference_at(&current, selection, &token);
        self.composer
            .set_value_with_selection(updated, caret..caret, window, cx);
        self.composer.focus(window, cx);
        if self.panel_covers_chat(window) {
            self.notice(self.theme.tr("Referenced in chat", "已引用到聊天"), cx);
        }
        cx.notify();
        true
    }

    pub(crate) fn insert_live_terminal_mention(
        &mut self,
        terminal_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.page != Page::Chat
            || self.onboarding.is_some()
            || self.overlay.is_some()
            || self.composer.is_composing(cx)
        {
            return false;
        }
        let Some(session) = self.sessions.get(self.active) else {
            return false;
        };
        if session.archived || session.live.source.origin.as_deref() == Some("bot_work") {
            return false;
        }
        let Some(token) = mentions::format_terminal_mention_token(terminal_id) else {
            return false;
        };
        let current = self.composer.value(cx);
        let selection = self.composer.input.read(cx).selected_range();
        let (updated, caret) = mentions::insert_reference_at(&current, selection, &token);
        self.composer
            .set_value_with_selection(updated, caret..caret, window, cx);
        self.composer.focus(window, cx);
        if self.panel_covers_chat(window) {
            self.notice(self.theme.tr("Referenced in chat", "已引用到聊天"), cx);
        }
        cx.notify();
        true
    }

    pub(crate) fn attach_paths(
        &mut self,
        index: usize,
        paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        if self.live.is_some() {
            self.select_attachments(index, attachments::Input::Paths(paths), cx);
            return;
        }
        let background = cx.background_executor().clone();
        let count = paths.len();
        cx.spawn(async move |this, cx| {
            let resolved = background
                .spawn(async move {
                    paths
                        .into_iter()
                        .filter_map(|path| {
                            let meta = std::fs::metadata(&path).ok()?;
                            let is_dir = meta.is_dir();
                            let preview = if !is_dir
                                && path
                                    .file_name()
                                    .and_then(|s| s.to_str())
                                    .is_some_and(is_image_extension)
                            {
                                attachments::ImagePreview::from_path(&path, attachments::COPY_BYTES)
                            } else {
                                None
                            };
                            Some((path, is_dir, meta.len(), preview))
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            _ = this.update(cx, |this, cx| {
                if this.sessions.get(index).is_none_or(|s| s.archived) {
                    this.notice(
                        this.theme.tr(
                            "The session is no longer available. No files were attached.",
                            "会话已不可用，未添加附件。",
                        ),
                        cx,
                    );
                    return;
                }
                let unreadable = count - resolved.len();
                this.add_resolved_paths(index, resolved, unreadable, cx);
            });
        })
        .detach();
    }

    fn prompt_attach_paths(&mut self, directories: bool, cx: &mut Context<Self>) {
        self.composer.open_menu = None;
        cx.notify();
        let index = self.active;
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: !directories,
            directories,
            multiple: !directories,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let result = rx.await;
            _ = this.update(cx, |this, cx| match result {
                Ok(Ok(Some(paths))) => this.attach_paths(index, paths, cx),
                Ok(Ok(None)) => {}
                Ok(Err(_)) | Err(_) => this.notice(
                    this.theme.tr(
                        "Could not open the attachment picker.",
                        "无法打开附件选择器。",
                    ),
                    cx,
                ),
            });
        })
        .detach();
    }

    pub(crate) fn prompt_open_project(&mut self, window: &Window, cx: &mut Context<Self>) {
        let editing_empty = (self.page == Page::Chat
            && self.overlay.is_none()
            && self
                .sessions
                .get(self.active)
                .is_some_and(|s| !s.archived && !s.running && s.is_draft()))
        .then_some(self.active);
        self.composer.open_menu = None;
        cx.notify();

        if self.is_remote_workspace() {
            self.open_remote_folder_picker(cx);
            return;
        }

        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        let background = cx.background_executor().clone();
        let live = self.live.is_some();
        cx.spawn_in(window, async move |this, cx| {
            let selected = match rx.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                Ok(Ok(None)) => return,
                Ok(Err(_)) | Err(_) => {
                    _ = cx.update(|_, cx| {
                        this.update(cx, |this, cx| {
                            this.notice(
                                this.theme.tr(
                                    "Could not open the folder picker.",
                                    "无法打开文件夹选择器。",
                                ),
                                cx,
                            );
                        })
                    });
                    return;
                }
            };
            let Some(raw_folder) = selected else {
                return;
            };
            if live {
                _ = cx.update(|_, cx| {
                    this.update(cx, |this, cx| {
                        if let Some(path) = raw_folder.to_str() {
                            this.open_live_project(path, cx);
                        } else {
                            this.notice(crate::host::live::label("invalid_path", this.theme), cx);
                        }
                    })
                });
                return;
            }
            let inspected = background
                .spawn(async move {
                    let canonical =
                        normalize_canonical_path(std::fs::canonicalize(&raw_folder).ok()?);
                    let meta = std::fs::metadata(&canonical).ok()?;
                    if !meta.is_dir() {
                        return None;
                    }
                    let read_dir = std::fs::read_dir(&canonical).ok()?;
                    let mut entries = Vec::new();
                    for item in read_dir {
                        let Ok(entry) = item else {
                            continue;
                        };
                        let file_name = entry.file_name().to_string_lossy().into_owned();
                        if !file_name.starts_with('.') {
                            entries.push(file_name);
                        }
                    }
                    entries.sort_by_key(|name| name.to_lowercase());
                    entries.dedup();
                    entries.truncate(24);
                    let base_name = canonical
                        .file_name()
                        .map(|n| n.to_string_lossy().trim().to_owned())
                        .filter(|n| !n.is_empty())
                        .unwrap_or_else(|| canonical.display().to_string());
                    let parent_name = canonical
                        .parent()
                        .and_then(|p| p.file_name())
                        .map(|n| n.to_string_lossy().trim().to_owned())
                        .filter(|n| !n.is_empty());
                    let git = canonical.join(".git").exists();
                    Some((canonical, base_name, parent_name, entries, git))
                })
                .await;

            _ = cx.update(|window, cx| {
                this.update(cx, |this, cx| {
                    let Some((folder, base_name, parent_name, entries, git)) = inspected else {
                        this.notice(
                            this.theme.tr(
                                "Could not read the selected project folder.",
                                "无法读取所选项目文件夹。",
                            ),
                            cx,
                        );
                        return;
                    };
                    let name = {
                        let session_projects: Vec<&str> =
                            this.sessions.iter().map(|s| s.project.as_str()).collect();
                        resolve_local_project_name(
                            &folder,
                            &base_name,
                            parent_name.as_deref(),
                            &this.composer.local_projects,
                            &session_projects,
                            this.demo,
                        )
                    };
                    if let Some(slot) = this
                        .composer
                        .local_projects
                        .iter_mut()
                        .find(|p| same_canonical_path(&p.path, &folder))
                    {
                        slot.name = name.clone();
                        slot.path = folder.clone();
                        slot.files = entries;
                        slot.git = git;
                    } else {
                        this.composer.local_projects.push(OpenedLocalProject {
                            name: name.clone(),
                            path: folder.clone(),
                            files: entries,
                            git,
                        });
                    }
                    this.register_local_project(name.clone(), folder, cx);
                    this.remember_live_project(Some(name.clone()), cx);

                    if this.page == Page::Chat
                        && this.overlay.is_none()
                        && Some(this.active) == editing_empty
                        && let Some(session) = this.sessions.get_mut(this.active)
                        && !session.archived
                        && !session.running
                        && session.messages.is_empty()
                    {
                        session.project = name;
                        this.composer.focus(window, cx);
                        cx.notify();
                    } else {
                        this.new_session(Some(name), window, cx);
                    }
                })
            });
        })
        .detach();
    }

    fn add_resolved_paths(
        &mut self,
        index: usize,
        entries: Vec<(PathBuf, bool, u64, Option<attachments::ImagePreview>)>,
        unreadable: usize,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        let slots = ATTACHMENT_LIMIT.saturating_sub(
            self.composer
                .drafts
                .get_mut(self.active, index)
                .attachments
                .len(),
        );
        let over_limit = entries.len() > slots;
        for (path, is_dir, size, preview) in entries.into_iter().take(slots) {
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| path.display().to_string());
            let (kind, detail) = if is_dir {
                (AttachmentKind::Folder, t.tr("Folder", "文件夹").to_owned())
            } else if is_image_extension(&name) {
                (AttachmentKind::Image, format_bytes(size))
            } else {
                (AttachmentKind::File, format_bytes(size))
            };
            let id = self.composer.alloc_attachment_id();
            self.composer
                .drafts
                .get_mut(self.active, index)
                .attachments
                .push(Attachment {
                    id,
                    name,
                    detail,
                    kind,
                    preview,
                });
        }
        if unreadable > 0 || over_limit {
            let reason = match (unreadable > 0, over_limit) {
                (true, true) => t.tr(
                    "Some files could not be read. Only 20 attachments fit in one message.",
                    "部分文件无法读取，每条消息最多可添加 20 个附件。",
                ),
                (true, false) => t.tr(
                    "Could not read one or more selected files.",
                    "无法读取所选的部分文件。",
                ),
                _ => t.tr(
                    "Only 20 attachments fit in one message",
                    "一条消息最多带 20 个附件",
                ),
            };
            self.notice(reason, cx);
        }
        cx.notify();
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn paste_test_image(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        let item = ClipboardItem {
            entries: vec![ClipboardEntry::Image(gpui::Image::from_bytes(
                gpui::ImageFormat::Png,
                bytes,
            ))],
        };
        self.handle_clipboard_paste(&item, None, cx);
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn latest_image_attachment_id(&self) -> Option<u64> {
        self.composer
            .drafts
            .current
            .attachments
            .iter()
            .rev()
            .find(|att| att.preview.is_some())
            .map(|att| att.id)
    }

    #[cfg(all(test, feature = "visual-tests"))]
    pub(crate) fn draft_attachment_names(&self, index: usize) -> Vec<&str> {
        self.composer
            .drafts
            .get(self.active, index)
            .into_iter()
            .flat_map(|draft| draft.attachments.iter().map(|item| item.name.as_str()))
            .collect()
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn remove_attachment_by_id(&mut self, id: u64, cx: &mut Context<Self>) {
        self.composer
            .drafts
            .current
            .attachments
            .retain(|att| att.id != id);
        cx.notify();
    }

    fn offers_workflow_mode(&self, index: usize) -> bool {
        let Some(session) = self.sessions.get(index) else {
            return false;
        };
        self.settings.workflow.enabled
            && (session.is_draft()
                || (!session.project.is_empty()
                    && session.session_available()
                    && (self.live.is_none() || session.live.session_key().is_some())
                    && session.live.source.listed()
                    && !self.session_is_swarm_worker(index)))
    }

    pub(crate) fn is_workflow_text_only(&self, index: usize) -> bool {
        self.offers_workflow_mode(index)
            && !self.sessions[index].project.is_empty()
            && self
                .composer
                .drafts
                .get(self.active, index)
                .is_some_and(|state| state.launch_mode == LaunchMode::Workflow)
    }

    fn handle_clipboard_paste(
        &mut self,
        item: &ClipboardItem,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        let t = self.theme;
        let text_only = self.is_workflow_text_only(self.active);
        let clipboard_text = item.text();
        let mut external_paths = Vec::new();
        let mut images = Vec::new();

        for entry in item.entries() {
            match entry {
                ClipboardEntry::ExternalPaths(paths) => {
                    external_paths.extend(paths.paths().iter().cloned());
                }
                ClipboardEntry::Image(image) => {
                    images.push(image);
                }
                ClipboardEntry::String(_) => {}
            }
        }

        if should_ignore_clipboard_images_for_text(clipboard_text.as_deref()) {
            images.clear();
        }

        if text_only && (!external_paths.is_empty() || !images.is_empty()) {
            self.notice(
                t.tr(
                    "A task takes text only: remove the attachments to send it.",
                    "需求只能是文字：工作流模式下不支持添加附件。",
                ),
                cx,
            );
            return true;
        }

        if !external_paths.is_empty() {
            self.attach_paths(self.active, external_paths, cx);
            return true;
        }

        if !images.is_empty() {
            if self.live.is_some() {
                self.paste_images(&images, cx);
                return true;
            }
            let target = self.active;
            let owned: Vec<_> = images.into_iter().cloned().collect();
            let background = cx.background_executor().clone();
            cx.spawn(async move |this, cx| {
                let prepared = background
                    .spawn(async move {
                        owned
                            .into_iter()
                            .map(|image| {
                                let fallback_len = image.bytes.len() as u64;
                                if let Some((bytes, ext)) =
                                    attachments::decode_clipboard_image(image)
                                {
                                    let len = bytes.len() as u64;
                                    let preview =
                                        attachments::ImagePreview::from_bytes(bytes.into());
                                    (len, ext, preview)
                                } else {
                                    (fallback_len, "png", None)
                                }
                            })
                            .collect::<Vec<_>>()
                    })
                    .await;
                _ = this.update(cx, |this, cx| {
                    let t = this.theme;
                    if this.sessions.get(target).is_none_or(|s| s.archived) {
                        return;
                    }
                    for (len, ext, preview) in prepared {
                        let current = &this
                            .composer
                            .drafts
                            .get_mut(this.active, target)
                            .attachments;
                        if current.len() >= ATTACHMENT_LIMIT {
                            this.notice(
                                t.tr(
                                    "Only 20 attachments fit in one message",
                                    "一条消息最多带 20 个附件",
                                ),
                                cx,
                            );
                            break;
                        }
                        let count = current
                            .iter()
                            .filter(|a| matches!(a.kind, AttachmentKind::Image))
                            .count()
                            + 1;
                        let name = if t.zh {
                            format!("图片 {count}.{ext}")
                        } else {
                            format!("Image {count}.{ext}")
                        };
                        let id = this.composer.alloc_attachment_id();
                        this.composer
                            .drafts
                            .get_mut(this.active, target)
                            .attachments
                            .push(Attachment {
                                id,
                                name,
                                detail: format_bytes(len),
                                kind: AttachmentKind::Image,
                                preview,
                            });
                    }
                    cx.notify();
                });
            })
            .detach();
            return true;
        }

        if let Some(text) = clipboard_text {
            if !self.composer.is_composing(cx) {
                let current_text = self.composer.value(cx);
                let max_units = self.host.is_some().then_some(crate::host::MAX_PROMPT_UNITS);
                match self.composer.quote_clipboard.paste_into(
                    &mut self.composer.drafts.current.quotes,
                    &current_text,
                    &text,
                    max_units,
                ) {
                    draft_quotes::PasteQuotesResult::NotQuote => {}
                    draft_quotes::PasteQuotesResult::TooLong => {
                        self.notice(crate::host::draft_limit_notice(t), cx);
                        return true;
                    }
                    draft_quotes::PasteQuotesResult::Inserted { remaining_text, .. } => {
                        if !remaining_text.is_empty()
                            && let Some(window) = window
                        {
                            let sel = self.composer.selected_range(cx);
                            let (updated, caret) = draft_quotes::insert_text_at_selection(
                                &current_text,
                                sel,
                                &remaining_text,
                            );
                            self.sessions[self.active].draft = updated.clone();
                            self.composer.set_value_with_selection(
                                updated,
                                caret..caret,
                                window,
                                cx,
                            );
                        }
                        self.note_live_draft_edited(self.active, cx);
                        cx.notify();
                        return true;
                    }
                }
            }
            if !text_only && should_attach_pasted_text(&text) {
                if self.composer.drafts.current.attachments.len() >= ATTACHMENT_LIMIT {
                    self.notice(
                        t.tr(
                            "Only 20 attachments fit in one message",
                            "一条消息最多带 20 个附件",
                        ),
                        cx,
                    );
                    return true;
                }
                let lines = text.lines().count();
                let id = self.composer.alloc_attachment_id();
                let count = self
                    .composer
                    .drafts
                    .current
                    .attachments
                    .iter()
                    .filter(|a| matches!(a.kind, AttachmentKind::Text { .. }))
                    .count()
                    + 1;
                let name = if t.zh {
                    format!("粘贴的文本 {count}")
                } else {
                    format!("Pasted text {count}")
                };
                let detail = if t.zh {
                    format!("{lines} 行")
                } else {
                    format!("{lines} lines")
                };
                self.composer.drafts.current.attachments.push(Attachment {
                    id,
                    name,
                    detail,
                    kind: AttachmentKind::Text { content: text },
                    preview: None,
                });
                cx.notify();
                return true;
            }
        }

        false
    }

    pub(crate) fn add_draft_quote(
        &mut self,
        session_ix: usize,
        input: draft_quotes::DraftQuoteInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.page != crate::Page::Chat
            || self.overlay.is_some()
            || (session_ix != self.active && !self.split.contains(session_ix))
        {
            return false;
        }
        let t = self.theme;
        if !self
            .sessions
            .get(session_ix)
            .is_some_and(|session| !session.archived)
        {
            return false;
        }
        if self.composer.is_composing(cx) {
            self.notice(t.tr("Finish composing first.", "请先完成输入法组字。"), cx);
            return false;
        }
        if draft_quotes::format_quote_block(&input.text).is_none() {
            return false;
        }
        self.focus_split(session_ix, window, cx);
        if self.active != session_ix {
            return false;
        }
        let existing = self.composer.value(cx);
        let max_units = self.host.is_some().then_some(crate::host::MAX_PROMPT_UNITS);
        match self
            .composer
            .drafts
            .current
            .quotes
            .add(&existing, input, max_units)
        {
            draft_quotes::AddQuoteOutcome::Added(_) => {
                self.note_live_draft_edited(session_ix, cx);
                self.reveal_composer(window, cx);
                cx.notify();
                true
            }
            draft_quotes::AddQuoteOutcome::TooLong => {
                self.notice(crate::host::draft_limit_notice(t), cx);
                false
            }
            draft_quotes::AddQuoteOutcome::Empty => false,
        }
    }

    fn toggle_quote_preview(
        &mut self,
        session_ix: usize,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active != session_ix {
            self.focus_split(session_ix, window, cx);
            if self.active != session_ix {
                return;
            }
        }
        self.composer.drafts.current.quotes.toggle_preview(&id);
        cx.notify();
    }

    fn remove_quote_chip(
        &mut self,
        session_ix: usize,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active != session_ix {
            return;
        }
        let current = self.composer.value(cx);
        let Some((_, cleaned)) = self.composer.drafts.current.quotes.remove(&id, &current) else {
            return;
        };
        if let Some(updated) = cleaned
            && !self.composer.is_composing(cx)
        {
            self.sessions[session_ix].draft = updated.clone();
            self.composer.set_value(updated, window, cx);
        }
        self.note_live_draft_edited(session_ix, cx);
        cx.notify();
    }

    fn copy_quote_chip(
        &mut self,
        session_ix: usize,
        id: String,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active != session_ix {
            return;
        }
        let Some(quote) = self.composer.drafts.current.quotes.get(&id).cloned() else {
            return;
        };
        if let Some(plain) = self.composer.quote_clipboard.copy_quote(&quote) {
            cx.write_to_clipboard(ClipboardItem::new_string(plain));
            self.notice(self.theme.tr("Copied", "已复制"), cx);
        }
    }

    fn expand_quote_chip_inline(
        &mut self,
        session_ix: usize,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active != session_ix {
            return;
        }
        let t = self.theme;
        if self.composer.is_composing(cx) {
            self.notice(t.tr("Finish composing first.", "请先完成输入法组字。"), cx);
            return;
        }
        let Some(quote) = self.composer.drafts.current.quotes.get(&id).cloned() else {
            return;
        };
        let remaining: Vec<draft_quotes::DraftQuote> = self
            .composer
            .drafts
            .current
            .quotes
            .items()
            .iter()
            .filter(|q| q.id != id)
            .cloned()
            .collect();
        let existing = self.composer.value(cx);
        let max_units = self.host.is_some().then_some(crate::host::MAX_PROMPT_UNITS);
        match draft_quotes::expand_quote_into_text(&existing, &quote, &remaining, max_units) {
            draft_quotes::ExpandQuoteResult::Expanded(merged) => {
                let _ = self.composer.drafts.current.quotes.remove(&id, &existing);
                self.sessions[session_ix].draft = merged.clone();
                self.composer.set_value(merged, window, cx);
                self.note_live_draft_edited(session_ix, cx);
                self.composer.focus(window, cx);
                cx.notify();
            }
            draft_quotes::ExpandQuoteResult::TooLong => {
                self.notice(crate::host::draft_limit_notice(t), cx);
            }
            draft_quotes::ExpandQuoteResult::Empty => {
                let _ = self.composer.drafts.current.quotes.remove(&id, &existing);
                cx.notify();
            }
        }
    }

    fn clear_all_quote_chips(
        &mut self,
        session_ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active != session_ix {
            return;
        }
        let current = self.composer.value(cx);
        let cleaned = self
            .composer
            .drafts
            .current
            .quotes
            .clear_cleaning_text(&current);
        if let Some(updated) = cleaned
            && !self.composer.is_composing(cx)
        {
            self.sessions[session_ix].draft = updated.clone();
            self.composer.set_value(updated, window, cx);
        }
        self.note_live_draft_edited(session_ix, cx);
        cx.notify();
    }

    fn handle_composer_copy(
        &mut self,
        cut: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.composer.editor_focused(window, cx)
            || self.composer.is_composing(cx)
            || self.composer.drafts.current.quotes.is_empty()
        {
            return false;
        }
        let text = self.composer.value(cx);
        let sel = self.composer.selected_range(cx);
        let quotes = self.composer.drafts.current.quotes.items().to_vec();
        if sel.start < sel.end {
            let selected = &text[sel.start..sel.end];
            if let Some(plain) = self
                .composer
                .quote_clipboard
                .copy_selection(&quotes, selected)
            {
                cx.write_to_clipboard(ClipboardItem::new_string(plain));
                if cut {
                    let (updated, caret) = draft_quotes::remove_range_and_prune_quotes(
                        &text,
                        sel,
                        &mut self.composer.drafts.current.quotes,
                    );
                    self.sessions[self.active].draft = updated.clone();
                    self.composer
                        .set_value_with_selection(updated, caret..caret, window, cx);
                    self.note_live_draft_edited(self.active, cx);
                    cx.notify();
                }
                return true;
            }
            if sel.start == 0
                && sel.end == text.len()
                && let Some(plain) = self
                    .composer
                    .quote_clipboard
                    .copy_all_quotes(&quotes, &text)
            {
                cx.write_to_clipboard(ClipboardItem::new_string(plain));
                if cut {
                    self.composer.drafts.current.quotes.clear();
                    self.sessions[self.active].draft.clear();
                    self.composer.set_value(String::new(), window, cx);
                    self.note_live_draft_edited(self.active, cx);
                    cx.notify();
                }
                return true;
            }
            return false;
        }
        if text.is_empty()
            && let Some(plain) = self.composer.quote_clipboard.copy_all_quotes(&quotes, "")
        {
            cx.write_to_clipboard(ClipboardItem::new_string(plain));
            if cut {
                self.composer.drafts.current.quotes.clear();
                self.note_live_draft_edited(self.active, cx);
            } else {
                self.notice(self.theme.tr("Copied", "已复制"), cx);
            }
            cx.notify();
            return true;
        }
        false
    }

    fn attach_session_artifact(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let t = self.theme;
        self.composer.open_menu = None;
        let has_deck = self
            .sessions
            .get(self.active)
            .is_some_and(|s| s.messages.contains(&Message::Deck));
        if !has_deck {
            self.navigate(Page::Artifacts, window, cx);
            return;
        }
        if self
            .composer
            .drafts
            .current
            .attachments
            .iter()
            .any(|a| matches!(a.kind, AttachmentKind::Artifact))
        {
            self.show_pane(Some(Pane::Deck), cx);
            return;
        }
        if self.composer.drafts.current.attachments.len() >= ATTACHMENT_LIMIT {
            self.notice(
                t.tr(
                    "Only 20 attachments fit in one message",
                    "一条消息最多带 20 个附件",
                ),
                cx,
            );
            return;
        }
        let id = self.composer.alloc_attachment_id();
        self.composer.drafts.current.attachments.push(Attachment {
            id,
            name: t
                .tr("Q4 Retention Deck", "第四季度留存率演示文稿")
                .to_owned(),
            detail: t.tr("Slides · v1", "幻灯片 · v1").to_owned(),
            kind: AttachmentKind::Artifact,
            preview: None,
        });
        cx.notify();
    }

    fn step_input_history(
        &mut self,
        index: usize,
        action: HistoryAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if (action == HistoryAction::Leave && !self.composer.input_history.is_browsing())
            || self.page != Page::Chat
            || self.active != index
            || self.onboarding.is_some()
            || !self.composer.editor_focused(window, cx)
            || self.composer.is_composing(cx)
            || self.composer.open_menu.is_some()
            || self.composer_inline_open(cx)
            || self.composer.lightbox.is_some()
            || self.overlay.is_some()
            || self.layout.drawer
            || self.layout.tabs_menu
            || self.sidebar.has_popup()
            || self.sidebar.peek.visible()
            || self.panel_covers_chat(window)
        {
            return false;
        }
        let text = self.composer.value(cx);
        let selection = self.composer.input.read(cx).selected_range();
        let sending = self.host.as_ref().is_some_and(|host| host.sending(index));
        let Some(session) = self.sessions.get(index) else {
            return false;
        };
        if session.archived {
            return false;
        }
        let step = self
            .composer
            .input_history
            .step(input_history::StepContext {
                session_ix: index,
                session_key: session.live.session_key(),
                messages: &session.messages,
                text: &text,
                selection,
                action,
                sending,
            });
        match step {
            input_history::HistoryStep::Pass => false,
            input_history::HistoryStep::Keep => true,
            input_history::HistoryStep::Apply { text, selection } => {
                self.composer.open_menu = None;
                self.composer.input_history.expect_apply(&text);
                self.composer.committed = self.composer.input.update(cx, |state, cx| {
                    state.set_value(text, window, cx);
                    let current = state.text().to_string();
                    let clamped = input_history::clamp_selection(&current, selection);
                    state.set_selected_range(clamped, cx);
                    state.text().clone()
                });
                cx.notify();
                true
            }
        }
    }

    fn try_empty_composer_queue_send(
        &mut self,
        index: usize,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.live.is_none()
            || self.page != crate::Page::Chat
            || self.active != index
            || !self.composer.editor_focused(window, cx)
            || !crate::queueundo_live::is_queue_send_now_shortcut(
                &event.keystroke,
                event.is_held,
                self.settings.send_with_enter,
                self.settings.queue_while_running,
            )
            || self.composer.has_pending_input(cx)
            || self.composer.committed.len() > 0
            || !self.composer.drafts.current.returned.is_empty()
            || self.composer.drafts.current.launch_mode != LaunchMode::Chat
            || self.composer.mention_target.is_some()
            || self.composer.lightbox.is_some()
            || self.composer_inline_open(cx)
            || self.overlay.is_some()
            || self.layout.drawer
            || self.layout.tabs_menu
            || self.sidebar.has_popup()
            || self.sidebar.peek.visible()
            || self.panel_covers_chat(window)
        {
            return false;
        }
        self.trigger_live_queue_send_first(index, cx)
    }

    fn composer_submit(&mut self, alternate: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.composer_submit_with(self.draft_delivery(self.active, alternate), window, cx);
    }

    fn composer_submit_with(
        &mut self,
        delivery: send::Delivery,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Never submit recovered text before the user has seen the combined draft.
        if self.composer.is_composing(cx) || self.flush_returned_draft(self.active, window, cx) {
            return;
        }
        if self.is_workflow_text_only(self.active) {
            self.submit_workflow(window, cx);
            return;
        }
        let t = self.theme;
        if self.sessions.get(self.active).is_none() {
            return;
        }
        let raw = self.composer.value(cx);
        let trimmed = raw.trim();

        if trimmed.is_empty()
            && self.composer.drafts.current.attachments.is_empty()
            && self.composer.drafts.current.quotes.is_empty()
        {
            return;
        }
        if self.try_intercept_builtin_command(&raw, window, cx) {
            return;
        }
        if let Some(reason) = self.attachment_notice(&self.composer.drafts.current, self.active) {
            self.notice(reason, cx);
            return;
        }
        if let Err(reason) = self.validate_composer_artifacts(cx) {
            self.notice(reason, cx);
            return;
        }
        if self.try_submit_bot_handoff(&raw, window, cx) {
            return;
        }
        if let Some(reason) = self.collaboration_saving_notice(self.active) {
            self.notice(reason, cx);
            return;
        }

        let draft_key = self.active_contributions_draft_key();
        let plugin_mentions = if self.live.is_some() {
            self.peek_market_contributions_draft_mentions(&draft_key, &raw)
        } else {
            Vec::new()
        };
        let computers = match self.draft_computer_mentions(&raw) {
            Ok(computers) => computers,
            Err(reason) => {
                self.notice(reason, cx);
                return;
            }
        };
        let terminal_refs = if self.live.is_some() {
            self.live_terminal
                .panels
                .get(&self.active)
                .map_or_else(Vec::new, |panel| {
                    let tabs = panel
                        .tabs
                        .iter()
                        .map(|tab| (tab.info.terminal.clone(), tab.info.name.clone()))
                        .collect::<Vec<_>>();
                    mentions::extract_terminal_refs(&raw, &tabs)
                })
        } else {
            Vec::new()
        };
        let message = match Submission::compose(
            &raw,
            &self.composer.drafts.current.attachments,
            self.composer.drafts.current.quotes.items(),
            self.live.is_some(),
            t,
        ) {
            Ok(message) => message
                .with_plugin_mentions(&raw, self.live.is_some(), plugin_mentions)
                .with_host_mentions(computers.clone())
                .with_terminal_refs(terminal_refs),
            Err(reason) => {
                self.notice(reason, cx);
                return;
            }
        };
        if self.is_new_session()
            && self.live.is_none()
            && let Err(code) = self.worktree_request_for_create(self.active)
        {
            self.notice(crate::host::live::label(code, t), cx);
            return;
        }
        let displayed = message.displayed();
        let active_project = self.sessions[self.active].project.clone();
        let was_new = self.is_new_session();
        if self.submit(
            message.with_delivery(
                delivery == send::Delivery::QuickReply,
                self.live.is_some() && self.sessions[self.active].archived,
            ),
            delivery != send::Delivery::Queue,
            window,
            cx,
        ) {
            if was_new && self.live.is_none() {
                self.composer.worktree.clear_after_create(&active_project);
            }
            if was_new && !computers.is_empty() {
                // Cancelled turns belong to the created session, not its project draft.
                self.sessions[self.active].stash.computers.extend(
                    computers
                        .into_iter()
                        .map(|item| (item.marker, item.computer.host_id)),
                );
            }
            let sent_quotes = self.composer.drafts.current.quotes.take_all();
            self.track_composed_text_with_quotes(displayed, raw, sent_quotes);
            self.composer.input_history.clear();
            self.composer.drafts.current.dismissed_suggestion = None;
            self.composer.drafts.current.attachments.clear();
            self.clear_market_contributions_draft_mentions(&draft_key);
            self.composer.open_menu = None;
            self.composer.drafts.current.launch_mode = LaunchMode::Chat;
            cx.notify();
        }
    }

    /// Submits a structured prompt directly to the active session without clobbering any
    /// unrelated text currently typed in the composer draft.
    pub(crate) fn submit_prompt_text(
        &mut self,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return false;
        }
        let Some(session) = self.sessions.get(self.active) else {
            return false;
        };
        if session.archived && self.live.is_none() {
            return false;
        }
        let prev_draft = self.composer.value(cx);
        let prev_sel = self.composer.selected_range(cx);
        let payload = trimmed.to_owned();
        let message = Submission::plain(payload.clone());
        let displayed = message.displayed();
        let delivery = self.draft_delivery(self.active, false);
        let sent = self.submit(
            message.with_delivery(delivery == send::Delivery::QuickReply, session.archived),
            delivery != send::Delivery::Queue,
            window,
            cx,
        );
        if sent {
            self.track_composed_text(displayed, payload);
            if !prev_draft.is_empty() {
                self.sessions[self.active].draft = prev_draft.clone();
                self.with_suppressed_draft_change(|this| {
                    this.composer
                        .set_value_with_selection(prev_draft, prev_sel, window, cx);
                });
            }
            self.composer.open_menu = None;
            cx.notify();
        }
        sent
    }

    fn render_popup_surface(
        &self,
        kind: ComposerMenu,
        id: &'static str,
        anchor: Anchor,
        width_px: f32,
        content: Div,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = self.theme;
        let surface = content
            .id(id)
            .w(px(width_px))
            .when(
                !matches!(
                    kind,
                    ComposerMenu::Context
                        | ComposerMenu::Project
                        | ComposerMenu::Worktree
                        | ComposerMenu::Artifact
                ),
                |d| d.p(px(4.)),
            )
            .rounded(px(
                if matches!(
                    kind,
                    ComposerMenu::Add | ComposerMenu::Permission | ComposerMenu::Collaboration
                ) {
                    10.
                } else {
                    12.
                },
            ))
            .border_1()
            .border_color(t.c("composer-line-strong"))
            .bg(t.c(
                if matches!(
                    kind,
                    ComposerMenu::Context
                        | ComposerMenu::Add
                        | ComposerMenu::Permission
                        | ComposerMenu::Collaboration
                ) {
                    "composer-bg"
                } else {
                    "bg-surface"
                },
            ))
            .text_color(t.c("text-primary"))
            .shadow(popover_shadow(t))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .on_mouse_down_out(cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                if this.composer.open_menu == Some(kind) {
                    if kind == ComposerMenu::Worktree {
                        this.commit_worktree_prefix(cx);
                    }
                    if kind == ComposerMenu::GithubRef {
                        this.dismiss_hash_ref_menu(cx);
                    }
                    this.composer.dismissed_at = Some((kind, ev.position));
                    this.composer.open_menu = None;
                    this.composer.mode_highlight = None;
                    cx.notify();
                }
            }));

        let y_offset: f32 = match anchor {
            _ if matches!(kind, ComposerMenu::Project | ComposerMenu::Worktree) => -8.,
            Anchor::TopLeft | Anchor::TopRight => 6.,
            _ if matches!(
                kind,
                ComposerMenu::Context | ComposerMenu::Send | ComposerMenu::Collaboration
            ) =>
            {
                -8.
            }
            _ => -6.,
        };
        let ms = match kind {
            ComposerMenu::Send => 100,
            ComposerMenu::Add | ComposerMenu::Permission => 380,
            ComposerMenu::Context | ComposerMenu::Model => 320,
            _ => 220,
        };
        let surface = crate::ui::motion::enter(surface, id, (0., -y_offset.signum() * 4.), ms, t);
        deferred(
            anchored()
                .anchor(anchor)
                .offset(point(px(0.), px(y_offset)))
                .snap_to_window_with_margin(px(8.))
                .child(surface),
        )
        .with_priority(100)
    }

    fn render_add_popover(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let full = self.composer.drafts.current.attachments.len() >= ATTACHMENT_LIMIT
            || self.composer.drafts.current.selecting.is_some();
        let mod_u = if cfg!(target_os = "macos") {
            "⌘U"
        } else {
            "Ctrl+U"
        };
        let live_mode = self.live.is_some();
        let has_deck = !live_mode
            && self
                .sessions
                .get(self.active)
                .is_some_and(|s| s.messages.contains(&Message::Deck));
        let artifact_label = if live_mode {
            t.tr("Attach artifact…", "添加产物…")
        } else if has_deck {
            t.tr("Attach Q4 Retention Deck", "添加第四季度留存率演示文稿")
        } else {
            t.tr("Browse artifacts…", "浏览产物…")
        };
        let pop_w = (width - 16.).clamp(210., 260.);

        let panel = col()
            .gap(px(1.))
            .child(
                menu_item(
                    "composer-add-files",
                    "Attachment01Icon",
                    t.tr("Add files and media…", "添加文件、图片或视频…"),
                    Some(mod_u),
                    !full,
                    t,
                )
                .when(!full, |d| {
                    d.on_click(cx.listener(|this, _, _, cx| {
                        this.prompt_attach_paths(false, cx);
                    }))
                }),
            )
            .child(
                menu_item(
                    "composer-add-folder",
                    "FolderAddIcon",
                    if live_mode {
                        t.tr("Add a project folder…", "添加项目内文件夹…")
                    } else {
                        t.tr("Add a folder…", "添加文件夹…")
                    },
                    None,
                    !full,
                    t,
                )
                .when(!full, |d| {
                    d.on_click(cx.listener(|this, _, _, cx| {
                        this.prompt_attach_paths(true, cx);
                    }))
                }),
            )
            .child(
                menu_item(
                    "composer-add-artifact",
                    "StackStarIcon",
                    artifact_label,
                    None,
                    !live_mode || !full,
                    t,
                )
                .when(!live_mode || !full, |d| {
                    d.on_click(cx.listener(move |this, _, window, cx| {
                        if live_mode {
                            this.open_artifact_picker(cx);
                        } else {
                            this.attach_session_artifact(window, cx);
                        }
                    }))
                }),
            )
            .children(self.render_external_browser_menu_item(cx))
            .child(div().my(px(3.)).h(px(1.)).bg(t.c("border-subtle")))
            .child(
                menu_item(
                    "composer-add-mention",
                    "AtIcon",
                    t.tr("Mention a file", "提及文件"),
                    Some("@"),
                    true,
                    t,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.insert_trigger_sign('@', window, cx);
                })),
            )
            .child(
                menu_item(
                    "composer-add-commands",
                    "CommandLineIcon",
                    t.tr("Commands", "命令"),
                    Some("/"),
                    true,
                    t,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.insert_trigger_sign('/', window, cx);
                })),
            )
            .when(self.has_github_ref_targets(), |menu| {
                menu.child(
                    menu_item(
                        "composer-add-github-ref",
                        "GitPullRequestIcon",
                        t.tr("Reference issue or PR", "引用 Issue 或 PR"),
                        Some("#"),
                        true,
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.insert_trigger_sign('#', window, cx);
                    })),
                )
            })
            .map(|menu| {
                let local_delegate = self.can_open_local_delegation(self.active);
                let state = self.cross_host_delegation_menu_state(self.active);
                menu.when(local_delegate || state.visible, |menu| {
                    menu.child(div().my(px(3.)).h(px(1.)).bg(t.c("border-subtle")))
                        .when(local_delegate, |menu| {
                            menu.child(
                                menu_item(
                                    "composer-add-delegate-local",
                                    "Share08Icon",
                                    t.tr("Delegate to agent…", "委派给智能体…"),
                                    None,
                                    true,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.composer.open_menu = None;
                                        this.open_local_delegation(this.active, window, cx);
                                    },
                                )),
                            )
                        })
                        .when(state.visible, |menu| {
                            menu.child(
                                menu_item(
                                    "composer-add-delegate-host",
                                    "ComputerIcon",
                                    if state.all_offline {
                                        t.tr("No paired computers online", "暂无在线的已配对电脑")
                                    } else {
                                        t.tr("Delegate to another computer…", "委派到其他电脑…")
                                    },
                                    None,
                                    !state.disabled,
                                    t,
                                )
                                .when(!state.disabled, |item| {
                                    item.on_click(cx.listener(|this, _, window, cx| {
                                        this.composer.open_menu = None;
                                        this.open_cross_host_delegation(this.active, window, cx);
                                    }))
                                }),
                            )
                        })
                })
            })
            .children(self.render_composer_add_plugin_section(self.active, cx));

        self.render_popup_surface(
            ComposerMenu::Add,
            "composer-menu-add",
            Anchor::BottomLeft,
            pop_w,
            panel,
            cx,
        )
    }

    fn render_permission_popover(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let index = self.active;
        let current = self.composer.drafts.current.permission;
        let highlighted = self.composer.mode_highlight;
        let pop_w = (width - 16.).clamp(240., 284.);

        let mut panel = col()
            .gap(px(2.))
            .child(permission_menu_header(t, PermissionMode::ALL.len() > 1));

        let mut prev_alert = false;
        for (idx, mode) in PermissionMode::ALL.into_iter().enumerate() {
            let look = mode.look();
            let alert = look.is_alert();
            if alert && idx > 0 && !prev_alert {
                panel = panel.child(permission_alert_divider(t));
            }
            prev_alert = alert;
            let selected = mode == current;
            let row_highlighted = highlighted == Some(idx);

            panel = panel.child(
                permission_menu_row(
                    t,
                    PermissionRow {
                        key: "composer-perm-item",
                        idx,
                        label: mode.label(t).to_owned(),
                        look,
                        selected,
                        highlighted: row_highlighted,
                        pending: false,
                        disabled: false,
                    },
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    if this.active != index {
                        return;
                    }
                    this.composer.drafts.current.permission = mode;
                    this.composer.open_menu = None;
                    this.composer.mode_highlight = None;
                    this.composer.focus(window, cx);
                    cx.notify();
                })),
            );
        }

        self.render_popup_surface(
            ComposerMenu::Permission,
            "composer-menu-permission",
            Anchor::BottomLeft,
            pop_w,
            panel,
            cx,
        )
    }

    fn render_model_popover(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let index = self.active;
        let (selected_idx, selected_model) = self.active_model();
        let current_effort = self.active_effort();
        let pop_w = (width - 16.).clamp(260., 380.);
        let show_bars = pop_w >= 340.;

        let fill = crate::ui::motion::GlideFill::default();
        let mut panel = col()
            .gap(px(0.))
            .child(fill.layer(crate::ui::motion::Fill::Model, t))
            .child(
                row()
                    .h(px(30.))
                    .px(px(8.))
                    .pt(px(2.))
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(crate::ui::ui_medium(t))
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Agent & model", "智能体和模型")),
                    )
                    .child(
                        div()
                            .id("composer-manage-agents")
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(5.))
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.composer.open_menu = None;
                                this.navigate(Page::Settings, window, cx);
                            }))
                            .child(t.tr("Manage…", "管理…")),
                    ),
            );

        for (idx, item) in MODELS.iter().copied().enumerate() {
            let selected = idx == selected_idx;
            let rating = live::model_rating(item.agent_name, item.name);
            panel = panel.child(
                row()
                    .id(("composer-model-item", idx))
                    .min_h(px(44.))
                    .px(px(8.))
                    .py(px(6.))
                    .gap(px(10.))
                    .rounded(px(6.))
                    .items_center()
                    .cursor_pointer()
                    .when(self.composer.model_picker.hovered_model == Some(idx), |d| {
                        d.child(fill.target())
                    })
                    .on_hover(cx.listener(move |this, &over, _, cx| {
                        models::hover_index(
                            &mut this.composer.model_picker.hovered_model,
                            idx,
                            over,
                            cx,
                        );
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.active != index {
                            return;
                        }
                        this.composer.drafts.current.model_override = Some(idx);
                        this.sessions[index].agent = item.agent_mark;
                        this.composer.open_menu = None;
                        this.composer.focus(window, cx);
                        cx.notify();
                    }))
                    .child(
                        row()
                            .size(px(20.))
                            .flex_shrink_0()
                            .justify_center()
                            .child(icon(
                                item.agent_mark,
                                16.,
                                agent_mark_color(item.agent_mark, t),
                            )),
                    )
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(
                                row()
                                    .gap(px(5.))
                                    .min_w_0()
                                    .items_center()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .text_size(px(t.ui))
                                            .line_height(px(18.))
                                            .font_weight(crate::ui::text_medium(&item.name))
                                            .text_color(t.c("text-primary"))
                                            .truncate()
                                            .child(item.name),
                                    )
                                    .when(selected, |d| {
                                        d.child(icon("Tick02Icon", 14., t.c("control-on")))
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .line_height(px(16.))
                                    .text_color(t.c("text-secondary"))
                                    .truncate()
                                    .child(t.tr(item.desc_en, item.desc_zh)),
                            ),
                    )
                    .when(show_bars, |d| {
                        d.when_some(rating, |d, r| {
                            d.child(live::render_rating_bars(
                                t,
                                r,
                                self.composer
                                    .model_picker
                                    .hovered_model
                                    .unwrap_or(selected_idx)
                                    == idx,
                            ))
                        })
                    }),
            );
        }

        let picker = &self.composer.model_picker;
        let labels = EffortLevel::ALL.map(|level| level.menu_label(t));
        let effort = crate::settings::effort_control(
            t,
            self.settings.effort_style,
            crate::settings::EffortOptions {
                id: "composer-effort-seg",
                label: t.tr("Thinking Level", "思考强度"),
                levels: &labels,
                active: current_effort as usize,
                disabled: false,
                pending: false,
                expanded: picker.effort_expanded || picker.effort_pinned,
            },
            cx,
            move |this, i, _, cx| {
                if this.active == index {
                    this.composer.drafts.current.effort = Some(EffortLevel::ALL[i]);
                    cx.notify();
                }
            },
            |this, cx| {
                this.composer.model_picker.effort_pinned = true;
                cx.notify();
            },
        )
        .on_hover(cx.listener(|this, hovered, _, cx| {
            this.composer.model_picker.effort_expanded = *hovered;
            if !*hovered {
                this.composer.model_picker.effort_pinned = false;
            }
            cx.notify();
        }));
        panel = panel
            .relative()
            .child(crate::settings::effort_glow(
                t,
                self.settings.effort_ambient_glow,
                current_effort as usize,
                labels.len(),
            ))
            .child(
                col()
                    .mt(px(4.))
                    .pt(px(4.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(effort),
            )
            .child(
                row()
                    .mt(px(4.))
                    .pt(px(6.))
                    .pb(px(2.))
                    .px(px(8.))
                    .gap(px(8.))
                    .items_center()
                    .justify_between()
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(t.c("text-tertiary"))
                            .child(selected_model.name),
                    )
                    .child(
                        row()
                            .flex_shrink_0()
                            .gap(px(2.))
                            .child(
                                row()
                                    .min_w(px(20.))
                                    .h(px(20.))
                                    .px(px(5.))
                                    .justify_center()
                                    .rounded(px(5.))
                                    .border_1()
                                    .border_color(t.c("border-default"))
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-tertiary"))
                                    .child("↑↓"),
                            )
                            .child(
                                row()
                                    .min_w(px(20.))
                                    .h(px(20.))
                                    .px(px(5.))
                                    .pb(px(1.5))
                                    .justify_center()
                                    .rounded(px(5.))
                                    .border_1()
                                    .border_color(t.c("border-default"))
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-tertiary"))
                                    .child("↵"),
                            ),
                    ),
            );

        self.render_popup_surface(
            ComposerMenu::Model,
            "composer-menu-model",
            Anchor::BottomRight,
            pop_w,
            panel,
            cx,
        )
    }

    fn render_project_popover(
        &self,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = self.theme;
        let current = self
            .sessions
            .get(self.active)
            .map_or("", |s| s.project.as_str())
            .to_owned();
        let query = self.composer.project_search.read(cx).text().to_string();
        let all = self.project_choices();
        let hints = std::rc::Rc::new(projects::name_hints(&all));
        let mut projects = filter_project_choices(all, &query);
        let pop_w = (width - 24.).max(1.).min((280. * t.ui_scale()).min(320.));
        let no_project_selected = current.is_empty();
        let show_none = projects::matches_no_project(&query, t.tr("No project", "无项目"));
        let highlight_none = show_none
            && !query.trim().is_empty()
            && self.composer.project_highlight.is_none()
            && projects.iter().all(|project| project.missing);
        let open_shortcut = self.settings.shortcuts.label("openProject");

        let search_bar = row()
            .h(px(38.))
            .px(px(12.))
            .gap(px(8.))
            .child(icon("Search01Icon", 15., t.c("text-tertiary")))
            .child(
                Input::new(&self.composer.project_search)
                    .xsmall()
                    .appearance(false)
                    .bordered(false)
                    .flex_1()
                    .min_w_0()
                    .text_size(px(t.ui))
                    .text_color(t.c("text-primary")),
            );

        let no_project_row = div().px(px(6.)).py(px(5.)).child(
            row()
                .id("composer-proj-none")
                .h(px(34.))
                .px(px(8.))
                .gap(px(10.))
                .rounded(px(8.))
                .justify_between()
                .cursor_pointer()
                .role(gpui::Role::Button)
                .aria_label(t.tr("No project", "无项目"))
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                .when(no_project_selected || highlight_none, |d| {
                    d.bg(t.c("bg-selected"))
                })
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.apply_project_choice(None, window, cx);
                }))
                .child(
                    row()
                        .gap(px(10.))
                        .min_w_0()
                        .child(icon(
                            "NoProjectMark",
                            16.,
                            t.c(if no_project_selected {
                                "text-primary"
                            } else {
                                "text-secondary"
                            }),
                        ))
                        .child(
                            div()
                                .text_size(px(t.ui))
                                .when(no_project_selected, |d| {
                                    d.font_weight(crate::ui::ui_medium(t))
                                })
                                .text_color(t.c(if no_project_selected {
                                    "text-primary"
                                } else {
                                    "text-secondary"
                                }))
                                .child(t.tr("No project", "无项目")),
                        ),
                )
                .when(no_project_selected, |d| {
                    d.child(icon("Tick02Icon", 14., t.c("text-primary")))
                }),
        );

        let mut items = col().px(px(6.)).pb(px(6.)).min_h_0();
        if projects.is_empty() && !highlight_none {
            items = items.child(
                div()
                    .p(px(8.))
                    .text_size(px(12. * t.ui_scale()))
                    .text_color(t.c("text-tertiary"))
                    .child(if query.trim().is_empty() {
                        t.tr("No recent projects", "暂无最近项目")
                    } else {
                        t.tr("No matching projects", "未找到匹配项目")
                    }),
            );
        } else {
            let row_height = 32. * t.ui_scale() + 2.;
            let highlighted = self
                .composer
                .project_highlight
                .as_ref()
                .or_else(|| {
                    projects
                        .iter()
                        .find(|p| !p.missing && !query.trim().is_empty())
                        .map(|p| &p.key)
                })
                .cloned();
            let split = projects.partition_point(|project| project.pinned_at.is_some());
            let recent = projects.split_off(split);
            let mixed = !projects.is_empty() && !recent.is_empty();
            let reserved = 126. + if show_none { 45. } else { 0. } + if mixed { 28. } else { 0. };
            let available = (height - reserved)
                .max(row_height * if mixed { 2. } else { 1. })
                .min(if mixed { 420. } else { 288. });
            let pinned_height = (projects.len() as f32 * row_height).min(if mixed {
                (available * 0.45).max(row_height)
            } else {
                available.min(224.)
            });
            let recent_height = (recent.len() as f32 * row_height)
                .min(available - pinned_height)
                .min(288.);
            for (id, title, projects, height, scroll) in [
                (
                    "composer-pinned-projects",
                    t.tr("Pinned", "置顶"),
                    projects,
                    pinned_height,
                    &self.composer.pinned_project_scroll,
                ),
                (
                    "composer-projects",
                    t.tr("Recent", "最近"),
                    recent,
                    recent_height,
                    &self.composer.project_scroll,
                ),
            ] {
                if projects.is_empty() {
                    continue;
                }
                let hints = hints.clone();
                let current = current.clone();
                let highlighted = highlighted.clone();
                let list = gpui::uniform_list(
                    id,
                    projects.len(),
                    cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                        range
                            .map(|idx| {
                                let project = &projects[idx];
                                let selected = project.key == current;
                                let chosen = project.key.clone();
                                let tip = project.key.clone();
                                let hint = hints.get(&project.key);
                                let active =
                                    !project.missing && highlighted.as_ref() == Some(&project.key);
                                let item = row()
                                    .when(active, |d| test_target(d, "composer-project-highlight"))
                                    .id(("composer-proj-item", idx))
                                    .h(px(row_height - 2.))
                                    .w_full()
                                    .px(px(8.))
                                    .gap(px(10.))
                                    .rounded(px(8.))
                                    .role(Role::Button)
                                    .aria_label(match hint {
                                        Some(hint) => format!("{}, {hint}", project.label),
                                        None => project.label.clone(),
                                    })
                                    .aria_selected(selected)
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(tip.clone()).build(window, cx)
                                    })
                                    .when(selected, |d| d.bg(t.c("bg-selected")))
                                    .when(active, |d| d.bg(t.c("bg-hover")))
                                    .when(!project.missing, |d| {
                                        d.cursor_pointer()
                                            .focusable()
                                            .tab_stop(true)
                                            .focus_visible(|s| {
                                                s.shadow(inset_ring(t.c("focus-ring-color")))
                                            })
                                            .hover(|s| s.bg(t.c("bg-hover")))
                                            .active(|s| s.bg(t.c("bg-selected")))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.apply_project_choice(
                                                    Some(chosen.clone()),
                                                    window,
                                                    cx,
                                                );
                                            }))
                                    })
                                    .child(project_folder_mark(project.git, t))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(px(t.ui))
                                            .when(selected, |d| {
                                                d.font_weight(crate::ui::text_medium(
                                                    &project.label,
                                                ))
                                            })
                                            .text_color(t.c(if selected || active {
                                                "text-primary"
                                            } else {
                                                "text-secondary"
                                            }))
                                            .truncate()
                                            .child(project.label.clone()),
                                    )
                                    .when_some(hint, |d, hint| {
                                        d.child(
                                            div()
                                                .min_w_0()
                                                .max_w(px(pop_w * 0.42))
                                                .text_size(px(12. * t.ui_scale()))
                                                .text_color(t.c("text-tertiary"))
                                                .truncate()
                                                .child(hint.clone()),
                                        )
                                    })
                                    .when(project.missing, |d| d.child(projects::missing_label(t)))
                                    .when(selected, |d| {
                                        d.child(icon("Tick02Icon", 14., t.c("text-primary")))
                                    });
                                div().w_full().h(px(row_height)).child(item)
                            })
                            .collect()
                    }),
                )
                .track_scroll(scroll)
                .h(px(height))
                .w_full();
                items = items
                    .child(
                        div()
                            .px(px(6.))
                            .pt(px(8.))
                            .pb(px(4.))
                            .text_size(px(12. * t.ui_scale()))
                            .font_weight(crate::ui::ui_medium(t))
                            .text_color(t.c("text-tertiary"))
                            .child(title),
                    )
                    .child(list);
            }
        }

        let open_row = div().p(px(6.)).child(
            row()
                .id("composer-proj-open")
                .h(px(34.))
                .px(px(8.))
                .gap(px(10.))
                .rounded(px(8.))
                .justify_between()
                .cursor_pointer()
                .role(gpui::Role::Button)
                .aria_label(t.tr("Open project…", "打开项目…"))
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.prompt_open_project(window, cx);
                }))
                .child(
                    row()
                        .gap(px(10.))
                        .min_w_0()
                        .child(icon("FolderOpenIcon", 15.5, t.c("text-secondary")))
                        .child(
                            div()
                                .text_size(px(t.ui))
                                .text_color(t.c("text-primary"))
                                .truncate()
                                .child(t.tr("Open project…", "打开项目…")),
                        ),
                )
                .when(!open_shortcut.is_empty(), |d| {
                    d.child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(12.))
                            .text_color(t.c("text-tertiary"))
                            .child(open_shortcut),
                    )
                }),
        );

        let panel = col()
            .child(search_bar)
            .child(div().h(px(1.)).w_full().bg(t.c("border-subtle")))
            .when(show_none, |d| {
                d.child(no_project_row)
                    .child(div().mx(px(10.)).h(px(1.)).bg(t.c("border-subtle")))
            })
            .child(items)
            .child(div().h(px(1.)).w_full().bg(t.c("border-subtle")))
            .child(open_row);

        self.render_popup_surface(
            ComposerMenu::Project,
            "composer-menu-project",
            Anchor::BottomLeft,
            pop_w,
            col().child(
                panel
                    .id("composer-menu-project-scroll")
                    .max_h(px((height - 24.).max(1.)))
                    .overflow_y_scroll(),
            ),
            cx,
        )
    }

    fn toolbar_menu_button(
        &self,
        id: &'static str,
        kind: ComposerMenu,
        label: impl Into<SharedString>,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let wash = self.theme.c("composer-hover-fill").opacity(0.65);
        self.toolbar_menu_button_with_wash(id, kind, label, focused, wash, cx)
    }

    fn toolbar_menu_button_with_wash(
        &self,
        id: &'static str,
        kind: ComposerMenu,
        label: impl Into<SharedString>,
        focused: bool,
        wash: Hsla,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let radius = if matches!(kind, ComposerMenu::Model | ComposerMenu::Stash) {
            toolbar_button_radius()
        } else {
            999.
        };
        let base = row()
            .when(focused, |d| test_target(d, id))
            .id(id)
            .relative()
            .rounded(px(radius))
            .h(px(if kind == ComposerMenu::Add {
                28.
            } else {
                28. * t.ui_scale()
            }));
        if !focused {
            return base;
        }
        let base = base.aria_label(label);
        if let Some(reason) = self.locked_controls(kind) {
            return base
                .role(gpui::Role::Group)
                .aria_description(reason)
                .cursor(CursorStyle::OperationNotAllowed)
                .tooltip(move |window, cx| Tooltip::new(reason).build(window, cx));
        }
        let open = self.composer.open_menu == Some(kind);
        let duration = if kind == ComposerMenu::Permission {
            200.
        } else {
            160.
        };
        base.role(gpui::Role::Button)
            .group(id)
            .aria_expanded(open)
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
            .cursor_pointer()
            .hover(move |s| s.text_color(t.c("composer-ink")))
            .active(|s| s.opacity(0.85))
            .child(motion::button_fill(
                if open { wash } else { wash.opacity(0.) },
                wash,
                radius,
                duration,
                t,
            ))
            .on_key_down(
                cx.listener(move |this, event: &gpui::KeyDownEvent, window, cx| {
                    let stroke = &event.keystroke;
                    if stroke.modifiers == gpui::Modifiers::default()
                        && matches!(stroke.key.as_str(), "up" | "down")
                        && !event.is_held
                        && !this.composer.is_composing(cx)
                        && this.composer.open_menu != Some(kind)
                    {
                        this.toggle_composer_menu(kind, window.mouse_position(), cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.toggle_composer_menu(kind, ev.position, cx);
                    if kind == ComposerMenu::Stash && this.composer.open_menu.is_none() {
                        this.composer.focus(window, cx);
                    }
                }),
            )
            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                if !matches!(ev, gpui::ClickEvent::Mouse(_)) {
                    this.toggle_composer_menu(kind, ev.position(), cx);
                    cx.stop_propagation();
                }
            }))
    }

    fn mode_menu_open(&self) -> bool {
        self.page == Page::Chat
            && matches!(
                self.composer.open_menu,
                Some(ComposerMenu::Permission | ComposerMenu::Collaboration)
            )
    }

    fn mode_menu_len_and_selected(&self) -> Option<(usize, Option<usize>)> {
        if self.live.is_some() {
            return self.live_mode_len_and_selected();
        }
        if self.host.is_none() {
            let sel = PermissionMode::ALL
                .iter()
                .position(|&m| m == self.composer.drafts.current.permission);
            return Some((PermissionMode::ALL.len(), sel));
        }
        None
    }

    fn step_mode_menu(&mut self, down: bool, cx: &mut Context<Self>) -> bool {
        if !self.mode_menu_open() || self.composer.is_composing(cx) {
            return false;
        }
        cx.stop_propagation();
        if let Some((len, sel)) = self.mode_menu_len_and_selected()
            && len > 0
        {
            let cur = self.composer.mode_highlight.filter(|&i| i < len).or(sel);
            let next = match (down, cur) {
                (true, Some(i)) => (i + 1) % len,
                (true, None) => 0,
                (false, Some(i)) => (i + len - 1) % len,
                (false, None) => len - 1,
            };
            self.composer.mode_highlight = Some(next);
            cx.notify();
        }
        true
    }

    fn pick_mode_by_index(
        &mut self,
        choice_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.mode_menu_open() {
            return false;
        }
        if self.live.is_some() {
            return self.pick_live_mode_index(choice_idx, window, cx);
        }
        if self.host.is_none() {
            let Some(&mode) = PermissionMode::ALL.get(choice_idx) else {
                return false;
            };
            self.composer.drafts.current.permission = mode;
            self.composer.open_menu = None;
            self.composer.mode_highlight = None;
            self.composer.focus(window, cx);
            cx.notify();
            return true;
        }
        false
    }

    fn accept_mode_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.mode_menu_open() || self.composer.is_composing(cx) {
            return false;
        }
        let Some((len, sel)) = self.mode_menu_len_and_selected() else {
            return self.composer.open_menu == Some(ComposerMenu::Collaboration);
        };
        let Some(idx) = self.composer.mode_highlight.filter(|&i| i < len).or(sel) else {
            return false;
        };
        self.pick_mode_by_index(idx, window, cx)
    }

    fn render_attachment_tray(
        &self,
        items: &[Attachment],
        focused: bool,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if items.is_empty() {
            return None;
        }
        let t = self.theme;

        Some(
            row()
                .px(px(4.))
                .mb(px(8.))
                .gap(px(8.))
                .flex_wrap()
                .children(items.iter().map(|att| {
                    let id = att.id;
                    let host_gone =
                        matches!(&att.kind, AttachmentKind::HostHeld(host) if host.gone);
                    if let Some(preview) = att.preview.as_ref() {
                        let preview_open = preview.clone();
                        let name_open = att.name.clone();
                        let tip = if host_gone {
                            format!(
                                "{} · {}",
                                attachments::display_image_title(&att.name),
                                t.tr("No longer available", "已不可用")
                            )
                        } else {
                            format!(
                                "{} · {}",
                                attachments::display_image_title(&att.name),
                                preview.meta_label()
                            )
                        };
                        let aria = if t.zh {
                            format!("预览图片 {}", att.name)
                        } else {
                            format!("Preview image {}", att.name)
                        };
                        let rm_label = t.tr("Remove attachment", "移除附件");
                        return test_target(div(), &format!("composer-att-thumb-{id}"))
                            .id(("composer-att-tile", id))
                            .relative()
                            .size(px(64.))
                            .flex_shrink_0()
                            .rounded(px(10.))
                            .overflow_hidden()
                            .bg(t.c("bg-subtle"))
                            .role(Role::Button)
                            .aria_label(aria)
                            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                            .when(focused, |d| {
                                d.cursor_pointer()
                                    .hover(|s| s.opacity(0.92))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        if host_gone {
                                            this.inspect_composer_attachment(id, window, cx);
                                        } else {
                                            this.open_image_lightbox(
                                                name_open.clone(),
                                                preview_open.clone(),
                                                window,
                                                cx,
                                            );
                                        }
                                    }))
                            })
                            .child(
                                gpui::img(preview.image())
                                    .size_full()
                                    .rounded(px(10.))
                                    .object_fit(ObjectFit::Cover),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .rounded(px(10.))
                                    .border_1()
                                    .border_color(if host_gone {
                                        t.c("danger")
                                    } else {
                                        t.c("border-default")
                                    }),
                            )
                            .child(
                                row()
                                    .id(("composer-att-rm", id))
                                    .absolute()
                                    .top(px(4.))
                                    .right(px(4.))
                                    .size(px(18.))
                                    .justify_center()
                                    .rounded_full()
                                    .role(Role::Button)
                                    .aria_label(rm_label)
                                    .bg(t.c("media-badge"))
                                    .border_1()
                                    .border_color(rgba(0xffffff26))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(t.c("media-overlay")))
                                    .when(focused, |d| {
                                        d.on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.remove_composer_attachment(id, cx);
                                            }),
                                        )
                                    })
                                    .child(icon("Cancel01Icon", 10., t.c("media-foreground"))),
                            )
                            .into_any_element();
                    }

                    let tile_icon = match &att.kind {
                        AttachmentKind::Selected(item) if item.folder() => {
                            icon("FolderMark", 16., t.c("project-folder-body"))
                        }
                        AttachmentKind::Selected(item) if item.image() => {
                            icon("Image01Icon", 15., t.c("text-secondary"))
                        }
                        AttachmentKind::HostHeld(host) if host.gone => {
                            icon("Alert02Icon", 15., t.c("danger"))
                        }
                        AttachmentKind::HostHeld(host)
                            if host.kind == attachments::HostAttachmentType::Folder =>
                        {
                            icon("FolderMark", 16., t.c("project-folder-body"))
                        }
                        AttachmentKind::HostHeld(host)
                            if host.kind == attachments::HostAttachmentType::Image =>
                        {
                            icon("Image01Icon", 15., t.c("text-secondary"))
                        }
                        AttachmentKind::Folder => {
                            icon("FolderMark", 16., t.c("project-folder-body"))
                        }
                        AttachmentKind::Image => icon("Image01Icon", 15., t.c("text-secondary")),
                        AttachmentKind::Artifact => icon("StackStarIcon", 15., t.c("brand-claude")),
                        AttachmentKind::LiveArtifact(art) => {
                            icon(art.kind.icon_name(), 15., art.kind.colors(t).0)
                        }
                        AttachmentKind::File
                        | AttachmentKind::Selected(_)
                        | AttachmentKind::HostHeld(_)
                        | AttachmentKind::Text { .. } => {
                            attachments::attachment_file_icon(&att.name, t)
                        }
                    };
                    let is_text = matches!(att.kind, AttachmentKind::Text { .. });
                    let is_artifact = matches!(att.kind, AttachmentKind::Artifact);
                    let is_host_held = matches!(att.kind, AttachmentKind::HostHeld(_));
                    let live_artifact_id = match &att.kind {
                        AttachmentKind::LiveArtifact(art) => Some(art.id.clone()),
                        _ => None,
                    };
                    let location = match &att.kind {
                        AttachmentKind::Selected(item) => Some(item.location().to_owned()),
                        _ => None,
                    };

                    test_target(row(), &format!("composer-att-file-{id}"))
                        .id(("composer-att-tile", id))
                        .h(px(40.))
                        .max_w(px(228.))
                        .pl(px(10.))
                        .pr(px(6.))
                        .gap(px(8.))
                        .rounded(px(12.))
                        .bg(t.c("bg-subtle"))
                        .shadow(inset_ring(if host_gone {
                            t.c("danger-border")
                        } else {
                            t.c("border-subtle")
                        }))
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .when(focused && (location.is_none() || is_host_held), |d| {
                            d.cursor_pointer()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if is_text {
                                        if this.composer.is_composing(cx) {
                                            this.notice(
                                                t.tr(
                                                    "Finish composing first.",
                                                    "请先完成输入法组字。",
                                                ),
                                                cx,
                                            );
                                            return;
                                        }
                                        let Some(i) = this
                                            .composer
                                            .drafts
                                            .current
                                            .attachments
                                            .iter()
                                            .position(|a| a.id == id)
                                        else {
                                            return;
                                        };
                                        let AttachmentKind::Text { content } =
                                            &this.composer.drafts.current.attachments[i].kind
                                        else {
                                            return;
                                        };
                                        let existing = this.composer.value(cx);
                                        let sel = this.composer.selected_range(cx);
                                        let (updated, caret) =
                                            draft_quotes::insert_text_at_selection(
                                                &existing, sel, content,
                                            );
                                        if this.host.is_some()
                                            && draft_quotes::serialized_utf16_units(
                                                &updated,
                                                this.composer.drafts.current.quotes.items(),
                                            ) > crate::host::MAX_PROMPT_UNITS
                                        {
                                            this.notice(crate::host::draft_limit_notice(t), cx);
                                            return;
                                        }
                                        this.composer.drafts.current.attachments.remove(i);
                                        this.sessions[this.active].draft = updated.clone();
                                        this.composer.set_value_with_selection(
                                            updated,
                                            caret..caret,
                                            window,
                                            cx,
                                        );
                                        this.note_live_draft_edited(this.active, cx);
                                        this.composer.focus(window, cx);
                                        cx.notify();
                                    } else if is_host_held {
                                        this.inspect_composer_attachment(id, window, cx);
                                    } else if let Some(ref artifact_id) = live_artifact_id {
                                        this.open_attached_live_artifact(
                                            artifact_id.clone(),
                                            window,
                                            cx,
                                        );
                                    } else if is_artifact {
                                        this.show_pane(Some(Pane::Deck), cx);
                                    } else {
                                        this.show_pane(Some(Pane::Files), cx);
                                    }
                                }))
                        })
                        .when_some(location, |d, path| {
                            d.aria_label(path.clone()).tooltip(move |window, cx| {
                                Tooltip::new(path.clone()).build(window, cx)
                            })
                        })
                        .child(tile_icon)
                        .child(
                            col()
                                .min_w_0()
                                .flex_1()
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .line_height(px(15.))
                                        .font_weight(crate::ui::text_medium(&att.name))
                                        .text_color(t.c("text-primary"))
                                        .truncate()
                                        .child(middle_truncate(&att.name, 24)),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .line_height(px(14.))
                                        .text_color(if host_gone {
                                            t.c("danger")
                                        } else {
                                            t.c("text-tertiary")
                                        })
                                        .truncate()
                                        .child(att.detail.clone()),
                                ),
                        )
                        .child(
                            test_target(row(), &format!("composer-att-rm-{id}"))
                                .id(("composer-att-rm", id))
                                .aria_label(t.tr("Remove attachment", "移除附件"))
                                .size(px(20.))
                                .justify_center()
                                .rounded(px(5.))
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-selected")))
                                .when(focused, |d| {
                                    d.on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.remove_composer_attachment(id, cx);
                                        },
                                    ))
                                })
                                .child(icon("Cancel01Icon", 12., t.c("text-tertiary"))),
                        )
                        .into_any_element()
                })),
        )
    }

    fn render_mode_track(
        &self,
        index: usize,
        launch_mode: Option<LaunchMode>,
        show_labels: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let fill = GlideFill::default();
        test_target(row(), "composer-mode-track")
            .id(("composer-mode-track", index))
            .relative()
            .h(px(26. * t.ui_scale()))
            .p(px(2.))
            .gap(px(2.))
            .flex_shrink_0()
            .rounded_full()
            .bg(t.c("segment-track"))
            .shadow(inset_ring(t.c("segment-track-border").opacity(if t.dark {
                0.85
            } else {
                0.65
            })))
            .child(fill.layer(Fill::Segment(t.c("segment-thumb-border")), t))
            .children([LaunchMode::Chat, LaunchMode::Workflow].map(|mode| {
                self.render_mode_segment(
                    index == self.active,
                    launch_mode,
                    mode,
                    show_labels,
                    &fill,
                    cx,
                )
            }))
    }

    fn render_mode_segment(
        &self,
        focused: bool,
        launch_mode: Option<LaunchMode>,
        mode: LaunchMode,
        show_label: bool,
        fill: &GlideFill,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let (id, icon_name, label) = match mode {
            LaunchMode::Chat => ("composer-mode-chat", "Message01Icon", t.tr("Chat", "对话")),
            LaunchMode::Workflow => (
                "composer-mode-workflow",
                "FlowIcon",
                t.tr("Workflow", "工作流"),
            ),
        };
        let active = launch_mode.unwrap_or(LaunchMode::Chat) == mode;
        let requires_project = mode == LaunchMode::Workflow && launch_mode.is_none();
        let fg = if active {
            t.c("segment-text-active")
        } else {
            t.c("segment-text")
        };
        let ic = if active {
            t.c("segment-text-active")
        } else {
            t.c("segment-icon")
        };

        let tooltip_text = match mode {
            LaunchMode::Chat => t.tr("One agent, one conversation", "一个智能体，一段对话"),
            LaunchMode::Workflow if requires_project => t.tr(
                "Choose a project to run a workflow",
                "工作流要在项目里运行，请先选一个项目",
            ),
            LaunchMode::Workflow => t.tr(
                "Agents work in steps and pause for your approval",
                "智能体分步推进，关键处等你确认",
            ),
        };

        test_target(row(), id)
            .id(id)
            .relative()
            .h(px(26. * t.ui_scale() - 4.))
            .px(px(if show_label { 10. } else { 8. }))
            .gap(px(5.))
            .rounded_full()
            .role(Role::Button)
            .aria_selected(active)
            .aria_label(label)
            .tooltip(move |window, cx| Tooltip::new(tooltip_text).build(window, cx))
            .when(active, |d| d.child(fill.target()))
            .when(focused, |d| {
                d.cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                    .when(!active, |d| d.hover(|s| s.bg(t.c("composer-hover-fill"))))
                    .on_click(cx.listener(move |this, _, window, cx| match mode {
                        LaunchMode::Workflow => this.activate_workflow_mode(window, cx),
                        LaunchMode::Chat => {
                            this.composer.open_menu = None;
                            this.composer.drafts.current.launch_mode = LaunchMode::Chat;
                            this.composer.focus(window, cx);
                            cx.notify();
                        }
                    }))
            })
            .child(icon(icon_name, 13.5, ic))
            .when(show_label, |d| {
                d.child(
                    div()
                        .text_size(px(12. * t.ui_scale()))
                        .line_height(px(14. * t.ui_scale()))
                        .font_weight(crate::ui::text_medium(label))
                        .text_color(fg)
                        .child(label),
                )
            })
    }

    pub(crate) fn render_composer(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        self.render_session_composer(self.active, width, height, window, cx)
    }

    pub(crate) fn render_secondary_composer(
        &mut self,
        session_ix: usize,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        self.render_session_composer(session_ix, width, height, window, cx)
    }

    fn render_suggestion(
        &self,
        index: usize,
        suggestion: SharedString,
        lines: usize,
        line_height: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let preview = suggestion_preview(&suggestion);
        row()
            .w_full()
            .min_w_0()
            .items_end()
            .pl(px(4.))
            .pr(px(6.))
            .gap(px(8.))
            .child(
                div()
                    .min_w_0()
                    .text_size(px(t.prose))
                    .line_height(px(line_height))
                    .text_color(t.c("shell-faint").opacity(HINT_OPACITY))
                    .whitespace_normal()
                    .line_clamp(lines.min(4))
                    .child(preview),
            )
            .child(
                row()
                    .when(index == self.active, |pill| {
                        crate::ui::test_target(pill, "composer-suggestion")
                    })
                    .id("composer-tab-pill")
                    .h(px(18.))
                    .mb(px(((line_height - 18.) / 2.).max(0.)))
                    .px(px(6.))
                    .flex_shrink_0()
                    .justify_center()
                    .rounded(px(5.))
                    .bg(t.c("bg-surface"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .when(index == self.active, |d| {
                        d.cursor_pointer()
                            .role(gpui::Role::Button)
                            .aria_label(t.tr("Accept suggestion", "采纳建议"))
                            .aria_description(suggestion.clone())
                            .aria_keyshortcuts("Tab")
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.take_suggestion(index, Some(&suggestion), window, cx);
                                cx.stop_propagation();
                            }))
                    })
                    .child(
                        div()
                            .text_size(px(11.))
                            .line_height(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-secondary"))
                            .child("Tab"),
                    ),
            )
    }

    fn render_session_composer(
        &mut self,
        index: usize,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let t = self.theme;
        let focused = self.active == index;
        // Cancelling a preedit need not emit InputEvent::Change.
        self.flush_returned_draft(index, window, cx);
        if focused && self.live.is_some() && self.composer.open_menu == Some(ComposerMenu::Mention)
        {
            let computers = self.browsing_computers(cx);
            if !self.is_remote_workspace() {
                self.load_live_hosts(cx);
            }
            if !computers {
                self.prepare_live_mentions(window, cx);
            }
            let query = if !computers && self.active_mention_browse_folder(cx).is_none() {
                self.ensure_live_bots_for_mentions(cx);
                self.active_mention_query_at_caret(cx)
            } else {
                None
            };
            self.sync_market_contributions_mention_query(query.as_deref(), cx);
        }
        let active_draft = focused.then(|| self.composer.value(cx));
        let composing = focused && self.composer.is_composing(cx);
        if let Some(text) = active_draft.as_deref() {
            if !composing
                && !self.composer.bot_handoff.is_pending_for(index)
                && let Some((row, handle, _)) = &self.composer.bot_handoff.preferred
                && *row == index
                && !bot_mentions::parse_leading_bot_mention(text)
                    .is_some_and(|target| target.handle.eq_ignore_ascii_case(handle))
            {
                self.composer.bot_handoff.preferred = None;
            }
            if self.supports_bot_direct_handoff(index) && text.starts_with(['@', '\u{FF20}']) {
                self.ensure_live_bots_for_mentions(cx);
            }
        }
        if focused && self.live.is_some() && self.composer.open_menu == Some(ComposerMenu::Slash) {
            self.prepare_live_commands(false, window, cx);
        }
        if let Some(text) = active_draft.as_deref()
            && self.live.is_some()
            && matches!(
                self.composer.open_menu,
                None | Some(ComposerMenu::GithubRef)
            )
            && !composing
        {
            if self.sync_hash_ref_menu(text, window, cx) {
                self.composer.open_menu = Some(ComposerMenu::GithubRef);
            } else if self.composer.open_menu == Some(ComposerMenu::GithubRef) {
                self.composer.open_menu = None;
                self.composer.hash_picker.reset_highlight();
            }
        }
        if focused && self.live.is_some() && self.composer.open_menu == Some(ComposerMenu::Model) {
            self.prepare_model_picker(window, cx);
        } else if self.sessions[index].live.preview.is_some() {
            self.sessions[index].live.preview = None;
        }
        if focused && self.composer.open_menu == Some(ComposerMenu::Project) {
            self.prepare_project_picker(window, cx);
        }
        if focused && self.composer.open_menu == Some(ComposerMenu::Stash) {
            self.prepare_stash_menu(window, cx);
        }
        if focused && self.live.is_some() && self.composer.open_menu == Some(ComposerMenu::Artifact)
        {
            self.prepare_artifact_picker(window, cx);
        }
        if focused {
            self.ensure_composer_workspace(cx);
            self.sync_live_attachments(index, cx);
        }
        if focused && self.composer.open_menu == Some(ComposerMenu::Worktree) {
            self.prepare_worktree_menu(window, cx);
        }
        let rewind_tray = self.rewind_tray(index, width, cx);
        let plugin_mention_chips = if focused && self.live.is_some() {
            let draft_key = self.draft_key_for_session_row(index);
            self.render_market_contributions_draft_chips(&draft_key, window, cx)
        } else {
            None
        };
        let draft = active_draft
            .as_deref()
            .unwrap_or(&self.sessions[index].draft);
        // The editor includes IME preedit text, while the draft only contains committed text.
        let (input_empty, has_text) = if composing {
            let input = self.composer.input.read(cx);
            (input.text().len() == 0, !input.value().trim().is_empty())
        } else {
            (draft.is_empty(), !draft.trim().is_empty())
        };
        let in_workflow = self.is_workflow_text_only(index);
        let mentioned = (!in_workflow)
            .then(|| self.leading_mentioned_bot(index, draft))
            .flatten();
        let bot_handoff_banner = self.render_bot_handoff_banner(
            index,
            focused,
            mentioned.as_ref().map(|(bot, _)| *bot),
            cx,
        );
        let bot_handoff_sent_banner = self.render_bot_handoff_sent_banner(index, focused, cx);
        let bot_handoff_label = mentioned
            .filter(|(_, parsed)| {
                !parsed.body.is_empty()
                    || self
                        .composer
                        .drafts
                        .get(self.active, index)
                        .is_some_and(|st| !st.attachments.is_empty() || !st.quotes.is_empty())
            })
            .map(|(bot, _)| {
                if t.zh {
                    SharedString::from(format!("转交给 {}", bot.name))
                } else {
                    SharedString::from(format!("Hand off to {}", bot.name))
                }
            });
        let bot_handoff_pending = self.composer.bot_handoff.is_pending_for(index);
        let stack = self.queue_stack(index, width, window, cx);
        let session = &self.sessions[index];
        let context = usage::Tray::for_session(session, self.settings.usage_composer_pills);
        if focused && context.is_none() && self.composer.open_menu == Some(ComposerMenu::Context) {
            self.composer.open_menu = None;
        }
        let default_state = SessionComposerState::default();
        let state = self
            .composer
            .drafts
            .get(self.active, index)
            .unwrap_or(&default_state);
        let is_new = session.is_draft();
        let starting = session.is_starting();
        let running = session.running;
        let waiting = session.waiting;
        let project = session.project.as_str();
        let has_project = !project.is_empty();
        let has_content = has_text || !state.attachments.is_empty() || !state.quotes.is_empty();
        if self.settings.prompt_cache_notices
            && has_content
            && !running
            && !waiting
            && let Some(expiry) = session.host_info.cache_expiry
        {
            self.composer
                .cache_notice
                .schedule_expiry(expiry.expires_at, cx);
        }
        // Keep the preview visible behind a popover. Acceptance still uses
        // active_suggestion, so Tab inside a menu cannot replace a draft.
        let stash_preview = (focused
            && !has_content
            && input_empty
            && !composing
            && self.composer.open_menu == Some(ComposerMenu::Stash))
        .then(|| self.stash_preview())
        .flatten();
        let suggestion = state
            .suggested_reply(
                session,
                t,
                self.host.is_some(),
                self.settings.prompt_suggestions,
                input_empty && !composing && stash_preview.is_none(),
            )
            .map(SharedString::new);

        let delivery = self.draft_delivery(index, false);
        let queue_reply = running && delivery == send::Delivery::Queue;
        let stop_hint = (focused
            && running
            && !waiting
            && !composing
            && !session.archived
            && self.overlay.is_none()
            && !self.has_escape_popup()
            && !self.has_blocking_non_overlay_popup())
        .then(|| self.stop_session_hint())
        .flatten();
        let target_placeholder: SharedString = if let Some(preview) = stash_preview {
            preview
        } else if suggestion.is_some() {
            SharedString::default()
        } else if session.archived && self.live.is_some() {
            t.tr(
                "Say something to restore and keep going…",
                "说一句就恢复，接着干…",
            )
            .into()
        } else if in_workflow {
            self.workflow_placeholder(index)
        } else if is_new {
            t.tr("Describe a task…", "描述一个任务…").into()
        } else if waiting
            && self
                .host
                .as_ref()
                .and_then(|h| h.first_pending_form(index))
                .is_some()
        {
            t.tr("Answer in the form above", "请在上方表单中回答")
                .into()
        } else if starting && !waiting {
            t.tr("Starting session…", "正在启动会话…").into()
        } else {
            reply_placeholder(
                t,
                waiting,
                running,
                delivery,
                stop_hint.as_deref(),
                self.stop_session_armed(index),
            )
        };

        if focused
            && self.composer.input.read(cx).presentation().placeholder() != &target_placeholder
        {
            self.composer.input.update(cx, |state, cx| {
                state.set_placeholder(target_placeholder.clone(), window, cx);
            });
        }
        if focused && in_workflow {
            let wf_search_ph: SharedString = t
                .tr(
                    "Search my workflows or templates…",
                    "搜索我的工作流或市场模板…",
                )
                .into();
            if self
                .composer
                .wf_search
                .read(cx)
                .presentation()
                .placeholder()
                != &wf_search_ph
            {
                self.composer.wf_search.update(cx, |state, cx| {
                    state.set_placeholder(wf_search_ph, window, cx);
                });
            }
        }

        self.schedule_live_draft_load(index, cx);
        let trays = [
            self.archived_session_tray(index, width, cx),
            self.recovery_tray(index, width, cx),
            rewind_tray,
            self.cache_notice_tray(index, width, has_content, cx),
            in_workflow
                .then(|| self.render_workflow_cap(index, width, cx))
                .flatten(),
            self.attachment_status(index, state, cx),
            self.inter_session_queue_tray(index, width, cx)
                .map(|tray| div().w_full().child(tray)),
            self.queue_feedback(index, width, cx),
        ];
        let has_top = trays.iter().any(Option::is_some);
        let line_h = t.prose * 1.55;
        if focused
            && self
                .composer
                .resize
                .height
                .is_some_and(|h| h <= 2. * line_h)
        {
            self.composer.resize.height = None;
        }
        let metrics = panes::Metrics {
            line: line_h,
            scale: t.ui_scale(),
        };
        let sizing = panes::ComposerLayout::fit(
            (height - session.queue.collapsed_height(metrics.scale)).max(1.),
            metrics,
            is_new,
            if has_top {
                session.inter_session_queue.collapsed_height().max(40.)
            } else {
                0.
            },
            !state.attachments.is_empty() || !state.quotes.is_empty(),
            self.composer.resize.height,
            window.viewport_size().height.as_f32(),
        );
        let compact = sizing.compact;
        let lines = sizing.rows;
        let editor_min_h = sizing.editor_height.unwrap_or(line_h * lines.min(2) as f32);
        let editor_max_h = sizing.editor_height.unwrap_or(line_h * lines as f32);
        let weak_for_paste = cx.weak_entity();

        let preview = (!focused && !input_empty).then(|| {
            let end = session
                .draft
                .match_indices('\n')
                .nth(lines - 1)
                .map_or(session.draft.len(), |(end, _)| end);
            SharedString::new(&session.draft[..end])
        });
        let textarea = if focused {
            // A fixed viewport already sets both bounds. Keep auto-grow stable
            // while dragging instead of resetting the editor at every line.
            let rows = if sizing.editor_height.is_some() {
                2
            } else {
                lines
            };
            if self.composer.editor_rows != rows {
                self.composer.editor_rows = rows;
                self.composer.input.update(cx, |input, cx| {
                    input.set_auto_grow(rows.min(2), rows, cx);
                });
            }
            Textarea::new(&self.composer.input)
                .aria_label(format!("{} · {}", t.tr("Message", "消息"), session.title))
                .xsmall()
                .appearance(false)
                .bordered(false)
                .w_full()
                .when_some(sizing.editor_height, |field, h| field.h(px(h)))
                .min_h(px(editor_min_h))
                .max_h(px(editor_max_h))
                .text_size(px(t.prose))
                .line_height(px(line_h))
                .text_color(t.c("text-primary"))
                .when(input_empty && !composing && suggestion.is_none(), |field| {
                    field.opacity(HINT_OPACITY)
                })
                .on_paste(move |item, window, cx| {
                    weak_for_paste
                        .update(cx, |this, cx| {
                            this.handle_clipboard_paste(item, Some(window), cx)
                        })
                        .unwrap_or(false)
                })
                .into_any_element()
        } else {
            let text = preview
                .clone()
                .unwrap_or_else(|| target_placeholder.clone());
            div()
                .w_full()
                .min_w_0()
                .px(px(4.))
                .min_h(px(editor_min_h))
                .max_h(px(editor_max_h))
                .whitespace_normal()
                .line_clamp(lines)
                .text_size(px(t.prose))
                .line_height(px(line_h))
                .text_color(if input_empty {
                    t.c("shell-faint").opacity(HINT_OPACITY)
                } else {
                    t.c("text-primary")
                })
                .child(text)
                .into_any_element()
        };

        let open_menu = if focused {
            self.composer.open_menu
        } else {
            None
        };
        let active_look = if self.host.is_some() {
            if session.is_draft() {
                session
                    .live
                    .checked
                    .as_ref()
                    .map_or(crate::host::live::ModeLook::Asks, |a| a.mode_look())
            } else {
                session.host_info.effective_mode_look()
            }
        } else {
            state.permission.look()
        };
        let collaboration = session.collaboration_mode().filter(|_| {
            self.live.is_some()
                && state.launch_mode != LaunchMode::Workflow
                && bot_handoff_label.is_none()
                && !bot_handoff_pending
        });
        if focused && collaboration.is_none() && open_menu == Some(ComposerMenu::Collaboration) {
            self.composer.open_menu = None;
        }
        let stash = stash::Toolbar::new(
            width,
            has_content && !composing,
            self.prompt_stash(index).count(),
        );
        // Reserve space for the longer English label and chevron, then fold to a 28px icon.
        let scale = t.ui_scale();
        let stash_space = if starting { 0. } else { stash.width(scale) };
        let (permission_width, compact_collaboration) = if !starting
            && stash.hide_permission_label(width)
        {
            (None, true)
        } else if collaboration.is_none() {
            (permission_label_width(width, stash_space, scale), false)
        } else if let Some(room) = permission_label_width(width - 88. * scale, stash_space, scale) {
            (Some(room), false)
        } else {
            (
                permission_label_width(width - 32., stash_space, scale),
                true,
            )
        };
        let permission_face = motion::PermissionFace::new(index, active_look, t, window, cx);
        let (model_mark, _, model_name) = self.session_agent_model(index);
        let effort = state.effort.unwrap_or_else(|| default_effort(is_new));
        let (permission_name, effort_name) = if self.host.is_some() {
            let mode = session
                .host_info
                .mode
                .as_deref()
                .filter(|x| !x.trim().is_empty());
            let level = session
                .host_info
                .effort
                .as_deref()
                .filter(|x| !x.trim().is_empty())
                .or_else(|| session.draft_effort());
            let mode = mode.or_else(|| session.live.checked.as_ref()?.label(true));
            (mode.unwrap_or(t.tr("Host permissions", "主机权限")), level)
        } else {
            (state.permission.label(t), Some(effort.button_label()))
        };
        let show_effort_on_btn = width >= 320.;
        let effort_label = effort_name
            .map(|level| model_line::effort_label(level, t.zh && self.settings.effort_translated));
        let model_title = model_line::whole(&model_name, effort_label, None);
        let wash = t.c("composer-hover-fill").opacity(0.65);

        let blocked = self
            .live_reason(index)
            .map(|reason| crate::host::live::label(reason, t))
            .or_else(|| self.collaboration_saving_notice(index))
            .or_else(|| self.attachment_notice(state, index));
        let can_send = has_content
            && (!waiting || running || bot_handoff_label.is_some())
            && !composing
            && !bot_handoff_pending
            && blocked.is_none();
        let offer_choices =
            can_send && bot_handoff_label.is_none() && self.can_offer_send_choices(index, cx);
        if focused && !offer_choices {
            self.composer.send_press.timer = None;
            if open_menu == Some(ComposerMenu::Send) {
                self.composer.open_menu = None;
            }
        }

        let send_slot = if in_workflow && (!running || has_content) {
            self.render_workflow_send_slot(
                width,
                index,
                (has_text || !state.quotes.is_empty())
                    && state.attachments.is_empty()
                    && !running
                    && !waiting
                    && !composing,
                cx,
            )
        } else if starting && !has_content {
            let label = t.tr("Starting session…", "正在启动会话…");
            row()
                .when(focused, |d| test_target(d, "composer-starting-btn"))
                .id("composer-starting-btn")
                .size(px(28. * t.ui_scale()))
                .ml(px(2.))
                .rounded_full()
                .justify_center()
                .flex_shrink_0()
                .bg(t.c("composer-chip-hover"))
                .when(focused, |d| {
                    d.role(gpui::Role::Status)
                        .aria_label(label)
                        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
                })
                .child(crate::thread::render_starting_dots(
                    ("composer-starting-dots", index),
                    t,
                    12.,
                    t.c("thread-fox"),
                ))
                .into_any_element()
        } else if running && !has_content {
            let stop_label = t.tr("Stop", "停止");
            let tooltip: SharedString = match stop_hint {
                Some(keys) => format!("{stop_label}  {keys}").into(),
                None => stop_label.into(),
            };
            row()
                .id("composer-stop-btn")
                .size(px(28. * t.ui_scale()))
                .ml(px(2.))
                .rounded_full()
                .justify_center()
                .flex_shrink_0()
                .bg(t.c("composer-ink"))
                .cursor_pointer()
                .hover(|s| s.opacity(0.88))
                .active(|s| s.opacity(0.75))
                .when(focused, |d| {
                    d.role(gpui::Role::Button)
                        .aria_label(stop_label)
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if this.active == index {
                                this.stop(window, cx);
                            }
                        }))
                })
                .child(div().size(px(8.)).rounded(px(1.6)).bg(t.c("composer-bg")))
                .into_any_element()
        } else {
            let send_label: SharedString = if let Some(label) = bot_handoff_label.clone() {
                label
            } else if delivery == send::Delivery::QuickReply {
                t.tr("Quick reply", "先快速回复").into()
            } else if queue_reply {
                t.tr("Queue a message", "排队一条消息").into()
            } else {
                t.tr("Send", "发送").into()
            };
            let fill = t.c(if can_send {
                "composer-send-bg"
            } else {
                "composer-chip-hover"
            });
            let button = row()
                .when(focused, |d| test_target(d, "composer-send-btn"))
                .id("composer-send-btn")
                .relative()
                .size(px(28. * t.ui_scale()))
                .ml(px(2.))
                .rounded_full()
                .justify_center()
                .flex_shrink_0()
                .child(motion::button_fill(
                    fill,
                    if can_send && focused {
                        t.c("primary-hover-from")
                    } else {
                        fill
                    },
                    999.,
                    200.,
                    t,
                ))
                .when(can_send, |d| {
                    let tip = if offer_choices {
                        let (now, shortcut) = send::choices(
                            self.settings.queue_while_running,
                            self.settings.send_with_enter,
                        )[0];
                        let text = match (now, t.zh) {
                            (_, true) if delivery == send::Delivery::QuickReply => {
                                format!("先快速回复 {shortcut} · 按住可切换发送方式")
                            }
                            (_, false) if delivery == send::Delivery::QuickReply => {
                                format!("Quick reply {shortcut} · hold for other options")
                            }
                            (true, true) => format!("立即发送 {shortcut} · 按住可加入队列"),
                            (false, true) => format!("排队 {shortcut} · 按住可立即发送"),
                            (true, false) => format!("Send now {shortcut} · hold to queue"),
                            (false, false) => format!("Queue {shortcut} · hold to send now"),
                        };
                        SharedString::new(text)
                    } else if queue_reply && bot_handoff_label.is_none() {
                        let shortcut = send::choices(true, self.settings.send_with_enter)[0].1;
                        SharedString::new(format!("{} {shortcut}", t.tr("Queue", "排队")))
                    } else {
                        send_label.clone()
                    };
                    d.cursor_pointer()
                        .hover(|s| s.text_color(t.c("composer-send-fg")))
                        .active(|s| s.opacity(0.85))
                        .when(focused, |d| {
                            d.role(gpui::Role::Button)
                                .aria_label(send_label)
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                                .tooltip(move |window, cx| {
                                    Tooltip::new(tip.clone()).build(window, cx)
                                })
                                .on_click(cx.listener(move |this, event, window, cx| {
                                    if this.active == index
                                        && this.composer.send_press.accepts_click(matches!(
                                            event,
                                            gpui::ClickEvent::Mouse(_)
                                        ))
                                    {
                                        this.composer_submit(false, window, cx);
                                    }
                                }))
                        })
                        .child(icon("ArrowUp02Icon", 16., t.c("composer-send-fg")))
                })
                .when(!can_send, |d| {
                    d.cursor_default()
                        .when_some(blocked.filter(|_| focused), |d, reason| {
                            d.cursor(CursorStyle::OperationNotAllowed)
                                .aria_description(reason)
                                .tooltip(move |window, cx| Tooltip::new(reason).build(window, cx))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if this.active == index {
                                        this.notice(reason, cx);
                                    }
                                }))
                        })
                        .child(if bot_handoff_pending {
                            crate::thread::render_working_dots(
                                ("handoff-sending", index),
                                t,
                                12.,
                                t.c("composer-muted"),
                            )
                        } else {
                            icon("ArrowUp02Icon", 16., t.c("composer-faint")).into_any_element()
                        })
                });
            if offer_choices {
                self.send_with_choices(button, index, width, cx)
            } else {
                button
                    .when(focused && can_send, |d| {
                        d.on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, _| {
                                this.composer.send_press = send::SendPress::default();
                            }),
                        )
                    })
                    .into_any_element()
            }
        };

        let tray_row = row()
            .w_full()
            .h(px(metrics.footer()))
            .px(px(SIDE_PADDING))
            .justify_between()
            .gap(px(tray::GROUP_GAP));
        let show_modes = self.offers_workflow_mode(index) && bot_handoff_label.is_none();
        let launch_mode = has_project.then_some(state.launch_mode);
        let bottom_tray = if is_new {
            let project_text = if has_project {
                self.live
                    .as_ref()
                    .map_or(project, |live| live.project_name(project))
            } else {
                t.tr("No project", "无项目")
            };
            let proj_open = open_menu == Some(ComposerMenu::Project);
            let proj_git = self.project_is_git(project);
            let missing = self
                .live
                .as_ref()
                .and_then(|live| live.project(project))
                .is_some_and(|p| p.missing);
            let viewport = window.viewport_size();
            let worktree_chip = self.render_worktree_tray_chip(index, focused, width, viewport, cx);
            let fold = start_tray(width, self.is_remote_workspace(), worktree_chip.is_some());

            tray_row
                .child(
                    row()
                        .gap(px(if fold.compact { 1. } else { 2. }))
                        .min_w_0()
                        .flex_1()
                        .overflow_hidden()
                        .child(self.render_host_chip(focused, fold.show_host_label, width, cx))
                        .child(
                            div()
                                .relative()
                                .min_w_0()
                                .child(
                                    self.tray_menu_button(
                                        "composer-tray-project-new",
                                        ComposerMenu::Project,
                                        project_text.to_owned(),
                                        focused,
                                        cx,
                                    )
                                    .h(px(26. * t.ui_scale()))
                                    .px(px(if !fold.show_project_label {
                                        5.
                                    } else if fold.compact {
                                        4.
                                    } else {
                                        tray::CHIP_PADDING
                                    }))
                                    .gap(px(if fold.compact { 3. } else { tray::LABEL_GAP }))
                                    .max_w(px(if fold.compact { 72. } else { 170. } * t.ui_scale()))
                                    .min_w_0()
                                    .when(focused && !proj_open, |d| {
                                        let tip = if has_project { project } else { project_text }
                                            .to_owned();
                                        d.tooltip(move |window, cx| {
                                            Tooltip::new(tip.clone()).build(window, cx)
                                        })
                                    })
                                    .child(if has_project {
                                        project_folder_mark(proj_git, t).into_any_element()
                                    } else {
                                        icon("NoProjectMark", 14.5, t.c("composer-muted"))
                                            .into_any_element()
                                    })
                                    .when(fold.show_project_label, |d| {
                                        d.child(
                                            div()
                                                .min_w_0()
                                                .text_size(px(if fold.compact {
                                                    11.5
                                                } else {
                                                    12.
                                                } * t.ui_scale()))
                                                .line_height(px(16. * t.ui_scale()))
                                                .text_color(t.c(if has_project || proj_open {
                                                    "text-primary"
                                                } else {
                                                    "composer-muted"
                                                }))
                                                .truncate()
                                                .child(project_text.to_owned()),
                                        )
                                    })
                                    .when(missing, |d| d.child(projects::missing_label(t))),
                                )
                                .when(proj_open, |d| {
                                    d.child(div().absolute().top_0().left_0().child(
                                        self.render_project_popover(
                                            viewport.width.as_f32(),
                                            viewport.height.as_f32(),
                                            cx,
                                        ),
                                    ))
                                }),
                        )
                        .children(worktree_chip),
                )
                .when(show_modes, |tray| {
                    tray.child(self.render_mode_track(
                        index,
                        launch_mode,
                        fold.show_mode_labels,
                        cx,
                    ))
                })
        } else {
            let shown_project = if has_project {
                self.live
                    .as_ref()
                    .map_or(project, |live| live.project_name(project))
            } else {
                t.tr("No project", "无项目")
            };
            let project_label = SharedString::new(shown_project);
            let project_path = if has_project {
                SharedString::new(project)
            } else {
                project_label.clone()
            };
            let font = self.settings.ui_font();
            let mono = self.settings.code_font();
            let size = 12. * t.ui_scale();
            let measure = |text: &str| tray::label_width(window, &font, size, text);
            let live_branch = (has_project && session.worktree.is_none())
                .then(|| self.composer.worktree.active_branch_label(project))
                .flatten();
            let branch_label = session
                .worktree
                .as_ref()
                .map(|wt| wt.branch.as_str())
                .or(live_branch.as_deref());
            let counts = (has_project && session.worktree.is_none())
                .then(|| self.branch_counts(index))
                .flatten();
            let show_mode_labels = width >= 514. * scale;
            // Account for the track, both icons and the segment padding before folding meters.
            let mode_width = if !show_modes {
                0.
            } else if show_mode_labels {
                tray::GROUP_GAP
                    + 83.
                    + measure(t.tr("Chat", "对话"))
                    + measure(t.tr("Workflow", "工作流"))
            } else {
                tray::GROUP_GAP + 65.
            };
            let tray_width = (width - mode_width).max(0.);
            let plugin_items = self.render_statusbar_plugin_items(focused, tray_width, window, cx);
            let fold = tray::Profile {
                host: if self.is_remote_workspace() {
                    tray::LABEL_GAP + measure(&self.current_computer_label()).min(120.)
                } else {
                    0.
                },
                project: (16.
                    + 2. * tray::CHIP_PADDING
                    + tray::LABEL_GAP
                    + measure(&project_label))
                .min(170. * t.ui_scale())
                    - 26.,
                branch: has_project.then(|| {
                    branch_label.map_or(0., |s| {
                        tray::label_width(window, &mono, size, s).min(180. * t.ui_scale())
                    })
                }),
                counts: counts.as_ref().map_or(0., |value| 6. + measure(value)),
                plugins: plugin_items.as_ref().map_or(0., |(_, reserved)| *reserved),
                meters: context
                    .map(|meter| meter.widths(&self.composer.usage, t, measure))
                    .unwrap_or_default(),
            }
            .fit(tray_width);

            tray_row
                .child(
                    row()
                        .gap(px(2.))
                        .min_w_0()
                        .flex_1()
                        .overflow_hidden()
                        .child(self.render_host_chip(
                            false,
                            fold.host && self.is_remote_workspace(),
                            width,
                            cx,
                        ))
                        .child(
                            row()
                                .id("composer-tray-project-active")
                                .h(px(26. * t.ui_scale()))
                                .px(px(if fold.project { tray::CHIP_PADDING } else { 5. }))
                                .gap(px(tray::LABEL_GAP))
                                .max_w(px(170. * t.ui_scale()))
                                .min_w_0()
                                .flex_shrink_0()
                                .rounded_full()
                                .aria_label(project_label.clone())
                                .tooltip({
                                    let label = project_path;
                                    move |window, cx| Tooltip::new(label.clone()).build(window, cx)
                                })
                                .when(
                                    focused
                                        && has_project
                                        && (self.host.is_none() || self.live.is_some()),
                                    |d| {
                                        d.role(gpui::Role::Button)
                                            .focusable()
                                            .tab_stop(true)
                                            .focus_visible(|s| {
                                                s.shadow(inset_ring(t.c("focus-ring-color")))
                                            })
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(wash))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.show_pane(Some(Pane::Files), cx);
                                            }))
                                    },
                                )
                                .child(if has_project {
                                    project_folder_mark(self.project_is_git(project), t)
                                        .into_any_element()
                                } else {
                                    icon("NoProjectMark", 14., t.c("composer-muted"))
                                        .into_any_element()
                                })
                                .when(fold.project, |d| {
                                    d.child(
                                        div()
                                            .min_w_0()
                                            .text_size(px(size))
                                            .line_height(px(16. * t.ui_scale()))
                                            .text_color(t.c("composer-muted"))
                                            .truncate()
                                            .child(project_label),
                                    )
                                }),
                        )
                        .when(has_project, |d| {
                            if let Some(wt) = &session.worktree {
                                d.child(self.render_active_worktree_tag(wt, fold.branch))
                            } else {
                                let name: SharedString = live_branch
                                    .as_deref()
                                    .unwrap_or(t.tr("Git branch", "Git 分支"))
                                    .to_owned()
                                    .into();
                                let open = open_menu == Some(ComposerMenu::Branch);
                                d.child(
                                    self.branch_tray_trigger(
                                        row()
                                            .id("composer-tray-branch")
                                            .h(px(26. * t.ui_scale()))
                                            .px(px(tray::CHIP_PADDING))
                                            .gap(px(tray::LABEL_GAP))
                                            .min_w_0()
                                            .rounded_full()
                                            .when(focused, |d| {
                                                d.role(Role::Button)
                                                    .aria_label(name.clone())
                                                    .aria_expanded(open)
                                                    .cursor_pointer()
                                                    .when(open, |d| d.bg(t.c("bg-selected")))
                                                    .when(!open, |d| {
                                                        d.hover(move |s| s.bg(wash)).tooltip(
                                                            move |window, cx| {
                                                                Tooltip::new(name.clone())
                                                                    .build(window, cx)
                                                            },
                                                        )
                                                    })
                                                    .focusable()
                                                    .focus_visible(|s| {
                                                        s.shadow(inset_ring(
                                                            t.c("focus-ring-color"),
                                                        ))
                                                    })
                                                    .tab_stop(true)
                                            })
                                            .child(icon(
                                                "GitBranchIcon",
                                                13.5,
                                                t.c("composer-muted"),
                                            ))
                                            .when_some(
                                                live_branch.filter(|_| fold.branch),
                                                |b, branch_name| {
                                                    b.child(
                                                        div()
                                                            .min_w_0()
                                                            .max_w(px(180. * t.ui_scale()))
                                                            .truncate()
                                                            .font(mono)
                                                            .text_size(px(size))
                                                            .line_height(px(16. * t.ui_scale()))
                                                            .text_color(t.c("composer-muted"))
                                                            .child(branch_name),
                                                    )
                                                },
                                            )
                                            .when_some(
                                                counts.filter(|_| fold.counts),
                                                |b, counts| {
                                                    b.child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .text_size(px(size))
                                                            .line_height(px(16. * t.ui_scale()))
                                                            .text_color(t.c("text-tertiary"))
                                                            .child(counts),
                                                    )
                                                },
                                            ),
                                        focused,
                                        cx,
                                    ),
                                )
                            }
                        }),
                )
                .children(plugin_items.map(|(element, _)| element))
                .when_some(context, |bar, meter| {
                    bar.child(self.render_context_meter(
                        meter,
                        focused,
                        fold,
                        width,
                        window.viewport_size().height.as_f32(),
                        cx,
                    ))
                })
                .when(show_modes, |tray| {
                    tray.child(self.render_mode_track(index, launch_mode, show_mode_labels, cx))
                })
        };

        let add_open = open_menu == Some(ComposerMenu::Add);
        let artifact_open = open_menu == Some(ComposerMenu::Artifact);
        let perm_open = open_menu == Some(ComposerMenu::Permission);
        let model_open = open_menu == Some(ComposerMenu::Model);

        let drop_workspace = (self.live.is_some() && !session.archived)
            .then(|| session.workspace_folder().map(str::to_owned))
            .flatten();

        let radius = crate::settings::themes::radius("composer-radius", 16.);
        let composer_card = col()
            .id("composer-root")
            .w_full()
            .max_w(px(width))
            .min_w_0()
            .rounded(px(radius))
            .bg(t.c("composer-tray-bg"))
            .shadow(outer_composer_shadow(t))
            .drag_over::<crate::files_live::TreeMoveDrag>(move |s, drag, _, _| {
                if drop_workspace.as_deref() == Some(drag.workspace.as_str()) {
                    s.shadow(inset_ring(t.c("focus-ring-color")))
                } else {
                    s
                }
            })
            .on_drop(cx.listener(
                move |this, drag: &crate::files_live::TreeMoveDrag, window, cx| {
                    if this.live.is_none() || drag.paths.is_empty() {
                        return;
                    }
                    if this.active != index {
                        this.focus_split(index, window, cx);
                    }
                    if this.active != index {
                        return;
                    }
                    let mut inserted = false;
                    for (i, raw_path) in drag.paths.iter().enumerate() {
                        let parsed =
                            crate::files_live::parse_root_file_tab_id(&drag.workspace, raw_path);
                        if parsed.is_external {
                            continue;
                        }
                        let is_folder = drag.folders.get(i).copied().unwrap_or(false);
                        if this.insert_live_file_mention(
                            mentions::FileMentionRequest {
                                session: index,
                                workspace: &drag.workspace,
                                path: parsed.path,
                                folder: is_folder,
                                lines: None,
                            },
                            window,
                            cx,
                        ) {
                            inserted = true;
                        }
                    }
                    if inserted {
                        cx.stop_propagation();
                    }
                },
            ))
            .when(!focused, |d| {
                let mut description = vec![permission_name, model_name.as_str()];
                if let Some(level) = effort_name {
                    description.push(if self.host.is_some() {
                        level
                    } else {
                        effort.menu_label(t)
                    });
                }
                if waiting {
                    description.push(self.waiting_label(index));
                } else if running {
                    description.push(t.tr("Running", "运行中"));
                }
                if in_workflow {
                    description.push(t.tr("Workflow", "工作流"));
                }
                if !state.quotes.is_empty() {
                    description.push(t.tr("Quoted", "含引用"));
                }
                description.extend(state.attachments.iter().map(|a| a.name.as_str()));
                d.role(gpui::Role::Button)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                    .aria_label(format!(
                        "{} · {}",
                        t.tr("Focus composer", "聚焦输入框"),
                        session.title
                    ))
                    .aria_description(description.join(" · "))
                    .when_some(preview, |d, value| d.aria_value(value))
                    .when(input_empty, |d| {
                        d.aria_placeholder(suggestion.clone().unwrap_or(target_placeholder))
                    })
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.focus_split(index, window, cx)),
                    )
            })
            .when(focused && !self.composer.has_pending_input(cx), |d| {
                if waiting {
                    d.key_context("WaitingComposer")
                } else if running && self.live.is_some() && !session.queue.items.is_empty() {
                    d.key_context("QueuedComposer")
                } else {
                    d
                }
            })
            .when(focused, |d| {
                d.capture_key_down(cx.listener(
                    move |this, event: &gpui::KeyDownEvent, window, cx| {
                        if this.active == index
                            && (this.stash_key(event, window, cx)
                                || this.model_row_key(event, window, cx))
                        {
                            cx.stop_propagation();
                            window.prevent_default();
                            return;
                        }
                        if this.mode_menu_open()
                            && this.active == index
                            && !event.is_held
                            && !this.composer.is_composing(cx)
                        {
                            let mods = event.keystroke.modifiers;
                            if !mods.control
                                && !mods.alt
                                && !mods.platform
                                && !mods.function
                                && !mods.shift
                            {
                                let key = event.keystroke.key.as_str();
                                if key.len() == 1
                                    && let Some(digit) = key.as_bytes().first().copied()
                                    && (b'1'..=b'9').contains(&digit)
                                    && this.pick_mode_by_index((digit - b'1') as usize, window, cx)
                                {
                                    cx.stop_propagation();
                                    window.prevent_default();
                                    return;
                                }
                                if (key == "home" || key == "end")
                                    && let Some((len, _)) = this.mode_menu_len_and_selected()
                                    && len > 0
                                {
                                    this.composer.mode_highlight =
                                        Some(if key == "home" { 0 } else { len - 1 });
                                    cx.stop_propagation();
                                    window.prevent_default();
                                    cx.notify();
                                    return;
                                }
                            }
                        }
                        if this.try_empty_composer_queue_send(index, event, window, cx) {
                            cx.stop_propagation();
                            window.prevent_default();
                            return;
                        }
                        if this.page == Page::Chat
                            && this.active == index
                            && this.onboarding.is_none()
                            && !event.is_held
                            && !this.sessions.get(index).is_none_or(|s| s.archived)
                            && this.composer.editor_focused(window, cx)
                            && !this.composer.is_composing(cx)
                            && this.composer.open_menu.is_none()
                            && !this.composer_inline_open(cx)
                            && this.composer.lightbox.is_none()
                            && this.overlay.is_none()
                            && !this.layout.drawer
                            && !this.layout.tabs_menu
                            && !this.sidebar.has_popup()
                            && !this.sidebar.peek.visible()
                            && !this.panel_covers_chat(window)
                            && crate::keys::matches_binding(&event.keystroke, "Alt+E")
                        {
                            let handled = if this.live.is_some() {
                                this.cycle_live_effort(cx)
                            } else if this.host.is_none() {
                                let next = this.active_effort().cycle();
                                this.composer.drafts.current.effort = Some(next);
                                cx.notify();
                                true
                            } else {
                                false
                            };
                            if handled {
                                cx.stop_propagation();
                                window.prevent_default();
                                return;
                            }
                        }
                        if this.active == index
                            && !this.settings.send_with_enter
                            && this.composer.editor_focused(window, cx)
                            && crate::keys::matches_binding(&event.keystroke, "Mod+Shift+Enter")
                        {
                            cx.stop_propagation();
                            window.prevent_default();
                            if !event.is_held && !this.composer.is_composing(cx) {
                                this.composer_submit(true, window, cx);
                            }
                        }
                    },
                ))
                // GPUI dispatches input actions before raw key events. Capture only
                // unmodified choices here, before the textarea can move or submit.
                .capture_action(cx.listener(move |this, _: &MoveDown, window, cx| {
                    if this.step_project_search(true, window, cx)
                        || this.step_mode_menu(true, cx)
                        || this.step_model(true, window, cx)
                    {
                        return;
                    }
                    if this.hash_ref_inline_open(cx) {
                        this.step_hash_ref_inline(true, window, cx);
                    } else if this.inline_open(cx) {
                        this.step_inline(true, window, cx);
                    } else if this.step_input_history(index, HistoryAction::Newer, window, cx) {
                        cx.stop_propagation();
                    }
                }))
                .capture_action(cx.listener(move |this, _: &MoveUp, window, cx| {
                    if this.step_project_search(false, window, cx)
                        || this.step_mode_menu(false, cx)
                        || this.step_model(false, window, cx)
                    {
                        return;
                    }
                    if this.hash_ref_inline_open(cx) {
                        this.step_hash_ref_inline(false, window, cx);
                    } else if this.inline_open(cx) {
                        this.step_inline(false, window, cx);
                    } else if this.step_input_history(index, HistoryAction::Older, window, cx) {
                        cx.stop_propagation();
                    }
                }))
                .capture_action(cx.listener(move |this, _: &MoveRight, window, cx| {
                    if this.move_model_column(true, window, cx)
                        || this.step_mention_folder(true, window, cx)
                    {
                        cx.stop_propagation();
                    }
                }))
                .capture_action(cx.listener(move |this, _: &MoveLeft, window, cx| {
                    if this.move_model_column(false, window, cx)
                        || this.step_mention_folder(false, window, cx)
                    {
                        cx.stop_propagation();
                    }
                }))
                .capture_action(cx.listener(|this, action: &Enter, window, cx| {
                    if this.accept_mode_menu(window, cx) || this.accept_model(window, cx) {
                        cx.stop_propagation();
                    } else if this.composer.is_composing(cx) {
                        this.composer.input.update(cx, |state, cx| {
                            EntityInputHandler::unmark_text(state, window, cx);
                        });
                        cx.stop_propagation();
                        cx.notify();
                    } else if !action.secondary
                        && !action.shift
                        && this.composer.editor_focused(window, cx)
                        && (this.accept_hash_ref_inline(window, cx)
                            || this.accept_inline(completions::Accept::Enter, window, cx))
                    {
                        cx.stop_propagation();
                    }
                }))
                // Textarea emits PressEnter and propagates submit actions. Consume
                // them here so the IME fallback cannot insert a newline into the
                // draft before the PressEnter subscriber reads it.
                .on_action(cx.listener(|this, action: &Enter, window, cx| {
                    if this.composer.editor_focused(window, cx)
                        && (action.secondary || !action.shift && this.settings.send_with_enter)
                    {
                        cx.stop_propagation();
                    } else {
                        cx.propagate();
                    }
                }))
                .capture_action(cx.listener(move |this, _: &IndentInline, window, cx| {
                    if this.composer.editor_focused(window, cx)
                        && !this.composer.is_composing(cx)
                        && (this.accept_hash_ref_inline(window, cx)
                            || this.accept_inline(completions::Accept::Tab, window, cx)
                            || this.take_suggestion(index, None, window, cx))
                    {
                        cx.stop_propagation();
                    }
                }))
                .capture_action(cx.listener(move |this, _: &OutdentInline, window, cx| {
                    let perm_menu = this.composer.open_menu == Some(ComposerMenu::Permission);
                    if this.page != Page::Chat
                        || this.active != index
                        || this.onboarding.is_some()
                        || this.sessions.get(index).is_none_or(|s| s.archived)
                        || (!perm_menu && !this.composer.editor_focused(window, cx))
                        || this.composer.is_composing(cx)
                        || (this.composer.open_menu.is_some() && !perm_menu)
                        || this.composer_inline_open(cx)
                        || this.composer.lightbox.is_some()
                        || this.overlay.is_some()
                        || this.layout.drawer
                        || this.layout.tabs_menu
                        || this.sidebar.has_popup()
                        || this.sidebar.peek.visible()
                        || this.panel_covers_chat(window)
                    {
                        return;
                    }
                    if this.live.is_some() {
                        if this.cycle_live_mode(cx) {
                            this.composer.mode_highlight = None;
                            cx.stop_propagation();
                        }
                    } else if this.host.is_none() {
                        this.composer.drafts.current.permission =
                            this.composer.drafts.current.permission.cycle_safe();
                        this.composer.mode_highlight = None;
                        cx.stop_propagation();
                        cx.notify();
                    }
                }))
                .capture_action(cx.listener(|this, _: &Copy, window, cx| {
                    if this.handle_composer_copy(false, window, cx) {
                        cx.stop_propagation();
                    }
                }))
                .capture_action(cx.listener(|this, _: &Cut, window, cx| {
                    if this.handle_composer_copy(true, window, cx) {
                        cx.stop_propagation();
                    }
                }))
                .capture_action(cx.listener(
                    move |this, _: &Escape, window, cx| {
                        // Escape in a marked range belongs to the input. Stop its
                        // fallback before the raw event reaches a popover or Find.
                        if this.composer.is_composing(cx) {
                            this.composer.input.update(cx, |state, cx| {
                                EntityInputHandler::unmark_text(state, window, cx);
                            });
                            cx.stop_propagation();
                            return;
                        }
                        if this.model_composing(cx)
                            || this.project_search_composing(cx)
                            || this.artifact_search_composing(cx)
                        {
                            return;
                        }
                        if this.has_escape_popup() || this.composer.queue_fan.is_open() {
                            cx.propagate();
                        } else if this.close_more_models(window, cx) {
                            cx.stop_propagation();
                        } else if let Some(closed) = this.composer.open_menu.take() {
                            if closed == ComposerMenu::GithubRef {
                                this.dismiss_hash_ref_menu(cx);
                            }
                            this.composer.mode_highlight = None;
                            this.composer.clear_mention_browse();
                            this.live_market.contributions.clear_mention_search_quiet();
                            this.composer.focus(window, cx);
                            cx.stop_propagation();
                            cx.notify();
                        } else if this.composer.collapse_quote_preview() {
                            this.composer.focus(window, cx);
                            cx.stop_propagation();
                            cx.notify();
                        } else if this.is_thread_find_open() {
                            cx.propagate();
                        } else if this.step_input_history(index, HistoryAction::Leave, window, cx) {
                            cx.stop_propagation();
                        } else if this
                            .sessions
                            .get(this.active)
                            .is_some_and(|session| session.running && !session.waiting)
                        {
                            // Only the raw key event distinguishes a new press
                            // from holding Escape after dismissing a popover.
                            cx.propagate();
                        } else if this.composer.editor_focused(window, cx)
                            && let Some(text) = this.active_suggestion(cx).map(str::to_owned)
                        {
                            this.composer.drafts.current.dismissed_suggestion = Some(text);
                            cx.stop_propagation();
                            cx.notify();
                        }
                    },
                ))
            })
            .when(has_top, |d| {
                d.child(
                    div()
                        .id("composer-top-trays")
                        .w_full()
                        .max_h(px(sizing.top_limit))
                        .overflow_y_scroll()
                        .child(col().w_full().children(trays.into_iter().flatten())),
                )
            })
            .child(
                col()
                    .id("composer-write-card")
                    .relative()
                    .w_full()
                    .min_w_0()
                    .pt(px(if compact { 6. } else { 14. }))
                    .px(px(SIDE_PADDING))
                    .pb(px(if compact { 6. } else { 10. }))
                    .rounded(px(radius))
                    .bg(t.c("composer-bg"))
                    .children(self.settings.theme_background("composer", t, radius))
                    .shadow(write_card_shadow(t))
                    .cursor(CursorStyle::IBeam)
                    .when(focused, |d| {
                        d.child(self.composer.stash_menu.measure_card())
                    })
                    .when(open_menu == Some(ComposerMenu::Stash), |d| {
                        d.child(self.render_stash_menu(width, has_content, cx))
                    })
                    .when(focused, |d| {
                        d.on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                if !window.default_prevented() {
                                    this.composer.focus(window, cx);
                                }
                            }),
                        )
                    })
                    .when_some(bot_handoff_sent_banner, |d, banner| d.child(banner))
                    .when_some(bot_handoff_banner, |d, banner| d.child(banner))
                    .when_some(plugin_mention_chips, |d, chips| {
                        d.child(div().w_full().pb(px(6.)).child(chips))
                    })
                    .when_some(
                        draft_quotes::render_quote_chips(
                            index,
                            &state.quotes,
                            focused,
                            t,
                            draft_quotes::QuoteChipActions {
                                on_toggle_preview: Workbench::toggle_quote_preview,
                                on_remove: Workbench::remove_quote_chip,
                                on_copy: Workbench::copy_quote_chip,
                                on_expand_inline: Workbench::expand_quote_chip_inline,
                                on_clear_all: Workbench::clear_all_quote_chips,
                            },
                            cx,
                        ),
                        |d, chips| d.child(chips),
                    )
                    .when_some(
                        self.render_attachment_tray(&state.attachments, focused, cx),
                        |d, tray| {
                            d.child(
                                div()
                                    .id("composer-attachments")
                                    .w_full()
                                    .max_h(px(sizing.attachments_limit))
                                    .overflow_y_scroll()
                                    .child(tray),
                            )
                        },
                    )
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .min_w_0()
                            .when_some(
                                open_menu.filter(|kind| match kind {
                                    ComposerMenu::Slash | ComposerMenu::Mention => {
                                        composing || self.inline_open(cx)
                                    }
                                    ComposerMenu::GithubRef => self.hash_ref_inline_open(cx),
                                    _ => false,
                                }),
                                |d, kind| {
                                    d.child(div().absolute().top_0().left(px(4.)).child(
                                        if kind == ComposerMenu::GithubRef {
                                            self.render_hash_ref_popover(width, cx)
                                                .into_any_element()
                                        } else {
                                            self.render_inline_popover(kind, width, cx)
                                                .into_any_element()
                                        },
                                    ))
                                },
                            )
                            .map(|field| {
                                let Some(suggestion) = suggestion else {
                                    return field.child(textarea);
                                };
                                // Give a long suggestion room to wrap without making the
                                // underlying empty textarea or its caret grow to four lines.
                                field
                                    .min_h(px(editor_min_h))
                                    .child(div().absolute().inset_0().child(textarea))
                                    .child(
                                        self.render_suggestion(
                                            index, suggestion, lines, line_h, cx,
                                        ),
                                    )
                            }),
                    )
                    .child(
                        row()
                            .w_full()
                            .min_w_0()
                            .h(px(metrics.tools()))
                            .mt(px(if compact { 6. } else { 14. }))
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                row()
                                    .gap(px(4.))
                                    .flex_shrink_0()
                                    .child(
                                        div()
                                            .relative()
                                            .flex_shrink_0()
                                            .child(
                                                self.toolbar_menu_button(
                                                    "composer-plus-btn",
                                                    ComposerMenu::Add,
                                                    t.tr("Add", "添加"),
                                                    focused,
                                                    cx,
                                                )
                                                .w(px(28.))
                                                .justify_center()
                                                .child(
                                                    icon(
                                                        "PlusSignIcon",
                                                        16.,
                                                        if add_open {
                                                            t.c("composer-ink")
                                                        } else {
                                                            t.c("composer-muted")
                                                        },
                                                    )
                                                    .group_hover("composer-plus-btn", |s| {
                                                        s.text_color(t.c("composer-ink"))
                                                    }),
                                                ),
                                            )
                                            .when(add_open, |d| {
                                                d.child(
                                                    div()
                                                        .absolute()
                                                        .top_0()
                                                        .left_0()
                                                        .child(self.render_add_popover(width, cx)),
                                                )
                                            })
                                            .when(artifact_open && self.live.is_some(), |d| {
                                                d.child(div().absolute().top_0().left_0().child(
                                                    self.render_artifact_picker_popover(width, cx),
                                                ))
                                            }),
                                    )
                                    .child(
                                        div()
                                            .relative()
                                            .flex_shrink_0()
                                            .child({
                                                let is_alert = active_look.is_alert();
                                                let fg = if is_alert {
                                                    t.c("danger")
                                                } else if perm_open {
                                                    t.c("composer-ink")
                                                } else {
                                                    t.c("composer-muted").opacity(0.86)
                                                };
                                                let icon_fg = if is_alert {
                                                    t.c("danger")
                                                } else if perm_open {
                                                    t.c("composer-ink")
                                                } else {
                                                    t.c("icon-default")
                                                };
                                                let perm_wash = if is_alert {
                                                    t.c("danger").opacity(0.08)
                                                } else {
                                                    t.c("composer-hover-fill").opacity(0.65)
                                                };
                                                self.toolbar_menu_button_with_wash(
                                                    "composer-permission-btn",
                                                    ComposerMenu::Permission,
                                                    SharedString::new(permission_name),
                                                    focused,
                                                    perm_wash,
                                                    cx,
                                                )
                                                .when_some(permission_width, |d, width| {
                                                    d.pl(px(8.))
                                                        .pr(px(10.))
                                                        .gap(px(6.))
                                                        .max_w(px(width))
                                                })
                                                .when(permission_width.is_none(), |d| {
                                                    d.w(px(28.)).justify_center()
                                                })
                                                .child(
                                                    permission_face.icon(
                                                        icon(active_look.icon_name(), 16., icon_fg)
                                                            .when(!is_alert, |d| {
                                                                d.group_hover(
                                                                    "composer-permission-btn",
                                                                    |s| {
                                                                        s.text_color(
                                                                            t.c("composer-ink"),
                                                                        )
                                                                    },
                                                                )
                                                            }),
                                                    ),
                                                )
                                                .when(permission_width.is_some(), |d| {
                                                    d.child(
                                                        div()
                                                            .text_size(px(t.ui))
                                                            .line_height(px(20. * t.ui_scale()))
                                                            .text_color(fg)
                                                            .opacity(permission_face.opacity)
                                                            .when(!is_alert, |d| {
                                                                d.group_hover(
                                                                    "composer-permission-btn",
                                                                    |s| {
                                                                        s.text_color(
                                                                            t.c("composer-ink"),
                                                                        )
                                                                    },
                                                                )
                                                            })
                                                            .min_w_0()
                                                            .truncate()
                                                            .child(SharedString::new(
                                                                permission_name,
                                                            )),
                                                    )
                                                })
                                            })
                                            .when(perm_open, |d| {
                                                d.child(div().absolute().top_0().left_0().child(
                                                    if self.live.is_some() {
                                                        self.live_permission_popover(width, cx)
                                                    } else {
                                                        self.render_permission_popover(width, cx)
                                                            .into_any_element()
                                                    },
                                                ))
                                            }),
                                    )
                                    .when_some(collaboration, |d, mode| {
                                        d.child(self.render_collaboration_trigger(
                                            mode,
                                            focused,
                                            compact_collaboration,
                                            width,
                                            cx,
                                        ))
                                    }),
                            )
                            .child(
                                row()
                                    .gap(px(4.))
                                    .min_w_0()
                                    .flex_1()
                                    .justify_end()
                                    .children(
                                        self.render_composer_plugin_actions(
                                            index, focused, width, cx,
                                        ),
                                    )
                                    .when(!starting, |d| {
                                        d.child(self.stash_toolbar(stash, focused, cx))
                                    })
                                    .child(if let Some(live) = &self.live {
                                        self.render_live_model_trigger(
                                            live,
                                            index,
                                            focused,
                                            width,
                                            window.viewport_size(),
                                            cx,
                                        )
                                    } else {
                                        div()
                                            .relative()
                                            .min_w_0()
                                            .child(
                                                self.toolbar_menu_button(
                                                    "composer-model-btn",
                                                    ComposerMenu::Model,
                                                    model_title,
                                                    focused,
                                                    cx,
                                                )
                                                .px(px(6.))
                                                .gap(px(6.))
                                                .min_w_0()
                                                .overflow_hidden()
                                                .font_weight(crate::ui::text_medium(&model_name))
                                                .text_size(px(t.ui))
                                                .line_height(px(20. * t.ui_scale()))
                                                .child(
                                                    row()
                                                        .size(px(18. * t.ui_scale()))
                                                        .flex_shrink_0()
                                                        .justify_center()
                                                        .child(icon(
                                                            model_mark,
                                                            14.,
                                                            agent_mark_color(model_mark, t),
                                                        )),
                                                )
                                                .child(
                                                    model_line::Trigger {
                                                        name: &model_name,
                                                        effort: effort_label
                                                            .filter(|_| show_effort_on_btn),
                                                        origin: None,
                                                        intense: self.host.is_none()
                                                            && effort == EffortLevel::Max,
                                                        open: model_open,
                                                        muted: false,
                                                    }
                                                    .render(&self.settings.model_line, width, t),
                                                )
                                                .child(
                                                    row().ml(px(-2.)).child(
                                                        if self
                                                            .locked_controls(ComposerMenu::Model)
                                                            .is_some()
                                                        {
                                                            icon(
                                                                "SquareLock02Icon",
                                                                14.,
                                                                t.c("composer-faint"),
                                                            )
                                                            .into_any_element()
                                                        } else {
                                                            crate::ui::chevron_down_up(
                                                                "demo-model-trigger",
                                                                model_open,
                                                                14.,
                                                                t.c("composer-muted"),
                                                                t,
                                                            )
                                                        },
                                                    ),
                                                ),
                                            )
                                            .when(model_open, |d| {
                                                d.child(
                                                    div().absolute().top_0().right_0().child(
                                                        self.render_model_popover(width, cx)
                                                            .into_any_element(),
                                                    ),
                                                )
                                            })
                                    })
                                    .child(send_slot),
                            ),
                    )
                    .when(
                        focused && !compact && sizing.editor_limit > 2. * line_h,
                        |d| d.child(self.editor_grip(2. * line_h, sizing.editor_limit, cx)),
                    ),
            )
            .when(sizing.show_footer, |d| d.child(bottom_tray));

        // Keep the stack outside the scrolling trays so it can fan over the transcript.
        let composer_card = match stack {
            Some(stack) => col()
                .w_full()
                .min_w_0()
                .child(stack)
                .child(composer_card)
                .into_any_element(),
            None => composer_card.into_any_element(),
        };

        if focused && in_workflow {
            div()
                .id("composer-workflow-scroll")
                .w_full()
                .max_h(px(height))
                .overflow_y_scroll()
                .child(
                    col()
                        .w_full()
                        .max_w(px(width))
                        .min_w_0()
                        .child(composer_card)
                        .children(self.render_workflow_launch_area(width, window, cx)),
                )
                .into_any_element()
        } else if focused
            && is_new
            && let Some(note) = self.render_worktree_note(index)
        {
            col()
                .w_full()
                .max_w(px(width))
                .min_w_0()
                .child(composer_card)
                .child(note)
                .into_any_element()
        } else {
            composer_card
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme(zh: bool) -> Theme {
        Theme {
            dark: true,
            zh,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    fn suggested_session() -> crate::session::Session {
        let mut session = crate::session::Session::new(
            String::new(),
            "session",
            crate::session::FAKE_AGENT,
            vec![Message::Assistant("ready".into())],
        );
        session.suggestion = Some(("Demo", "演示"));
        session
    }

    #[test]
    fn suggestion_display_collapses_whitespace_but_acceptance_preserves_host_text() {
        let mut session = suggested_session();
        let state = SessionComposerState::default();
        let reply = |s: &crate::session::Session| {
            state
                .suggested_reply(s, theme(true), true, true, true)
                .map(str::to_owned)
        };
        assert_eq!(reply(&session), None); // Never substitute the demo hint on a host.
        session.host_info.suggestion = Some("\n \t".into());
        assert_eq!(reply(&session), None);
        let text = "  Check   tests.\r\n\t再试一次  ";
        session.host_info.suggestion = Some(text.into());
        let accepted = reply(&session).unwrap();
        assert_eq!(accepted, text);
        assert_eq!(suggestion_preview(&accepted), "Check tests. 再试一次");
        assert_eq!(
            state.suggested_reply(&session, theme(true), false, true, true),
            Some("演示")
        );
    }

    #[test]
    fn suggestions_yield_to_settings_input_attachments_review_and_queue() {
        let mut session = suggested_session();
        session.host_info.suggestion = Some("Next".into());
        let mut state = SessionComposerState::default();
        let visible = |s: &crate::session::Session, d: &SessionComposerState| {
            d.suggested_reply(s, theme(false), true, true, true)
                .is_some()
        };
        assert!(visible(&session, &state));
        state.launch_mode = LaunchMode::Workflow;
        assert!(!visible(&session, &state));
        state.launch_mode = LaunchMode::Chat;
        assert!(visible(&session, &state));
        assert_eq!(
            state.suggested_reply(&session, theme(false), true, false, true),
            None
        );
        assert_eq!(
            state.suggested_reply(&session, theme(false), true, true, false),
            None
        );
        state.attachments.push(Attachment {
            id: 1,
            name: "file".into(),
            detail: String::new(),
            kind: AttachmentKind::File,
            preview: None,
        });
        assert!(!visible(&session, &state));
        state.attachments.clear();
        let _ = state.quotes.add(
            "",
            draft_quotes::DraftQuoteInput::from_text("quoted passage"),
            None,
        );
        assert!(!visible(&session, &state));
        state.quotes.clear();
        session.running = true;
        assert!(!visible(&session, &state));
        session.running = false;
        session.waiting = true;
        assert!(!visible(&session, &state));
        session.waiting = false;
        session.queue.pending.insert(1, "submitted".into());
        assert!(!visible(&session, &state));
        session.queue.pending.clear();
        session.queue.items.push(crate::queue::Item {
            entry: "1".into(),
            text: "queued".into(),
            editable: true,
        });
        assert!(!visible(&session, &state));
        session.queue.items.clear();
        assert!(visible(&session, &state));
        session.archived = true;
        assert!(!visible(&session, &state));
        session.archived = false;
        session.messages.clear();
        assert!(!visible(&session, &state));
    }

    #[test]
    fn dismissal_follows_the_split_draft_and_expires_for_different_text() {
        let mut session = suggested_session();
        session.host_info.suggestion = Some("First".into());
        let mut drafts = panes::Drafts::default();
        drafts.current.dismissed_suggestion = session.host_info.suggestion.clone();
        drafts.switch(0, 1);
        assert_eq!(
            drafts
                .current
                .suggested_reply(&session, theme(false), true, true, true),
            Some("First")
        );
        let previous = drafts.get(1, 0).unwrap();
        assert_eq!(
            previous.suggested_reply(&session, theme(false), true, true, true),
            None
        );
        drafts.switch(1, 0);
        assert_eq!(
            drafts
                .current
                .suggested_reply(&session, theme(false), true, true, true),
            None
        );
        session.host_info.suggestion = Some("Second".into());
        assert_eq!(
            drafts
                .current
                .suggested_reply(&session, theme(false), true, true, true),
            Some("Second")
        );
        drafts.current.dismissed_suggestion = Some("Demo".into());
        assert_eq!(
            drafts
                .current
                .suggested_reply(&session, theme(true), false, true, true),
            None
        );
    }

    #[test]
    fn approval_takes_precedence_over_a_running_turn_and_blocks_immediate_sends() {
        use send::Delivery::*;
        for queue in [true, false] {
            let delivery = if queue { Queue } else { Steer };
            assert_eq!(
                &*reply_placeholder(theme(true), true, true, delivery, Some("Esc"), true),
                "等待你的授权"
            );
            assert_eq!(
                &*reply_placeholder(theme(false), true, true, delivery, Some("Esc"), false),
                "Waiting for your approval"
            );
            for alternate in [true, false] {
                assert!(!send_immediately(true, queue, alternate));
                assert_eq!(
                    send_immediately(false, queue, alternate),
                    queue == alternate
                );
            }
        }
        assert_eq!(
            &*reply_placeholder(theme(true), false, true, Queue, Some("Esc"), false),
            "排队一条消息 · Esc 停止"
        );
        assert_eq!(
            &*reply_placeholder(theme(false), false, true, Steer, Some("Esc"), false),
            "Send into this turn · Esc stops"
        );
        assert_eq!(
            &*reply_placeholder(theme(false), false, false, Queue, Some("Esc"), true),
            "Reply…"
        );
    }

    #[test]
    fn running_placeholder_tracks_the_stop_shortcut_and_quick_reply() {
        use send::Delivery::*;
        for (zh, delivery, keys, armed, expected) in [
            (true, Queue, Some("双击 Esc"), true, "再按一次 Esc 停止"),
            (
                false,
                Steer,
                Some("Esc ×2"),
                true,
                "Press Esc again to stop",
            ),
            (
                true,
                QuickReply,
                Some("双击 Esc"),
                false,
                "插话并先快速回复 · 双击 Esc 停止",
            ),
            (
                false,
                QuickReply,
                Some("Ctrl+F8"),
                false,
                "Send for a quick reply · Ctrl+F8 stops",
            ),
            (false, Queue, None, false, "Queue a message"),
            (true, Steer, None, true, "立即发送一条消息"),
        ] {
            let prompt = reply_placeholder(theme(zh), false, true, delivery, keys, armed);
            assert_eq!(&*prompt, expected);
        }
    }

    #[test]
    fn text_only_host_rejects_a_mixed_draft_before_submission() {
        let item = |kind| Attachment {
            id: 1,
            name: "draft".into(),
            detail: String::new(),
            kind,
            preview: None,
        };
        let pasted = item(AttachmentKind::Text {
            content: "actual text".into(),
        });
        assert!(host_attachment_notice(theme(true), true, std::slice::from_ref(&pasted)).is_none());
        for kind in [
            AttachmentKind::File,
            AttachmentKind::Folder,
            AttachmentKind::Image,
            AttachmentKind::Artifact,
        ] {
            let mixed = [pasted.clone(), item(kind)];
            assert!(
                host_attachment_notice(theme(true), true, &mixed)
                    .unwrap()
                    .contains("已保留草稿")
            );
            assert!(host_attachment_notice(theme(false), false, &mixed).is_none());
        }
    }

    #[test]
    fn tray_fold_adapts_across_narrow_and_wide_widths() {
        let wide_new = start_tray(672., false, true);
        assert!(wide_new.show_host_label);
        assert!(wide_new.show_project_label);
        assert!(wide_new.show_mode_labels);

        let narrow_new = start_tray(565., false, true);
        assert!(!narrow_new.show_host_label);
        assert!(narrow_new.show_project_label && narrow_new.show_mode_labels);
        assert!(!start_tray(390., false, false).show_mode_labels);
        assert!(!start_tray(460., false, true).show_mode_labels);
        assert!(start_tray(460., false, false).show_mode_labels);
        assert!(start_tray(494., true, false).show_host_label);
        assert!(!start_tray(493., true, false).show_host_label);
        assert!(!start_tray(493., false, false).show_host_label);
        assert!(start_tray(314., false, true).show_project_label);
        assert!(!start_tray(313., false, true).show_project_label);
        assert!(start_tray(363., false, true).compact);
        assert!(!start_tray(364., false, true).compact);

        let mut profile = tray::Profile {
            project: 105.,
            counts: 34.,
            branch: Some(86.),
            meters: tray::MeterWidths {
                context: 34.,
                ..Default::default()
            },
            ..Default::default()
        };
        let mid_active = profile.fit(370.);
        assert!(
            mid_active.project && mid_active.branch && !mid_active.counts && mid_active.context
        );
        let tight = profile.fit(250.);
        assert!(!tight.project && !tight.context);
        profile.meters.context_alert = true;
        assert!(profile.fit(250.).context);
    }

    #[test]
    fn permission_name_yields_to_the_model_and_stash_on_narrow_splits() {
        let blank = stash::Toolbar::new(340., true, 0).width(1.);
        let full = stash::Toolbar::new(500., true, 1).width(1.);
        assert_eq!(permission_label_width(330., 0., 1.), None);
        assert_eq!(permission_label_width(340., blank, 1.), Some(96.));
        assert!(permission_label_width(340., 0., 1.) > permission_label_width(340., blank, 1.));
        assert_eq!(permission_label_width(500., full, 1.), Some(180.));
        assert_eq!(permission_label_width(340., blank, 1.5), None);
    }

    #[test]
    fn permission_shift_tab_cycle_skips_full_access() {
        let mut mode = PermissionMode::AskBeforeEdits;
        for _ in 0..8 {
            mode = mode.cycle_safe();
            assert_ne!(mode, PermissionMode::FullAccess);
        }
        assert_eq!(
            PermissionMode::FullAccess.cycle_safe(),
            PermissionMode::AskBeforeEdits
        );
    }

    #[test]
    fn slash_and_mention_queries_parse_cleanly() {
        assert_eq!(active_slash_query("/rev"), Some("rev"));
        assert_eq!(active_slash_query("/review now"), None);
        assert_eq!(active_mention_query("check @src/rep"), Some((6, "src/rep")));
        assert_eq!(active_mention_query("请看@src/说明"), Some((6, "src/说明")));
        assert_eq!(active_mention_query("email@domain.com"), None);
    }

    #[test]
    fn middle_truncate_preserves_file_extension() {
        let shortened = middle_truncate("ci-failure-retention-report-1042.log", 18);
        assert!(shortened.ends_with(".log"));
        assert!(shortened.contains('…'));
    }

    #[test]
    fn local_project_naming_reuses_same_path_and_disambiguates_collisions() {
        let p1 = PathBuf::from(if cfg!(windows) {
            r"E:\work\habit-tracker"
        } else {
            "/work/habit-tracker"
        });
        let name1 = resolve_local_project_name(
            &p1,
            "habit-tracker",
            Some("work"),
            &[],
            &["habit-tracker"],
            true,
        );
        assert_eq!(name1, "work/habit-tracker");

        let locals = vec![OpenedLocalProject {
            name: name1.clone(),
            path: p1.clone(),
            files: vec!["Cargo.toml".to_owned()],
            git: true,
        }];
        let reused = resolve_local_project_name(
            &p1,
            "habit-tracker",
            Some("work"),
            &locals,
            &["habit-tracker", &name1],
            true,
        );
        assert_eq!(reused, "work/habit-tracker");

        let p2 = PathBuf::from(if cfg!(windows) {
            r"D:\work\habit-tracker"
        } else {
            "/other/work/habit-tracker"
        });
        let name2 = resolve_local_project_name(
            &p2,
            "habit-tracker",
            Some("work"),
            &locals,
            &["habit-tracker", &name1],
            true,
        );
        assert_eq!(name2, "work/habit-tracker (2)");
    }

    #[test]
    fn filter_project_choices_matches_name_and_path_case_insensitively() {
        let choices = vec![
            ProjectChoice {
                key: "/code/Kettu".into(),
                label: "Kettu".into(),
                git: true,
                missing: false,
                pinned_at: None,
            },
            ProjectChoice {
                key: "/code/random_signal".into(),
                label: "random_signal".into(),
                git: false,
                missing: false,
                pinned_at: None,
            },
        ];
        assert_eq!(filter_project_choices(choices.clone(), "").len(), 2);
        let filtered = filter_project_choices(choices, "sig");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].label, "random_signal");
        assert!(!filtered[0].git);
    }

    #[test]
    fn github_ref_menu_trigger_inserts_hash_and_replaces_selected_reference() {
        let (inserted, caret) = mentions::insert_sign_at("check", 5..5, '#');
        assert_eq!(inserted, "check #");
        let span = github_refs::active_hash_ref_in_selection(&inserted, caret..caret);
        assert!(github_refs::hash_picker_shown(span, None, false));
        assert_eq!(span.unwrap().query, "");

        let (replaced, next_caret) =
            github_refs::replace_hash_ref_at("check #42", 9..9, "octo/kettu#42").unwrap();
        assert_eq!(replaced, "check octo/kettu#42 ");
        assert_eq!(next_caret, replaced.len());
        assert!(
            github_refs::active_hash_ref_in_selection(&replaced, next_caret..next_caret).is_none()
        );
    }

    #[test]
    fn pasted_text_threshold_matches_upstream_and_ignores_spreadsheet_images() {
        let multi_line = (0..25)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!should_attach_pasted_text(&multi_line));
        assert!(!should_attach_pasted_text(&"a".repeat(PASTED_TEXT_CHARS)));
        assert!(should_attach_pasted_text(
            &"a".repeat(PASTED_TEXT_CHARS + 1)
        ));
        assert!(!should_attach_pasted_text(
            &"🦊".repeat(PASTED_TEXT_CHARS / 2)
        ));
        assert!(should_attach_pasted_text(
            &"🦊".repeat(PASTED_TEXT_CHARS / 2 + 1)
        ));

        assert!(!should_ignore_clipboard_images_for_text(None));
        assert!(!should_ignore_clipboard_images_for_text(Some(
            "single word"
        )));
        assert!(should_ignore_clipboard_images_for_text(Some("col1\tcol2")));
        assert!(should_ignore_clipboard_images_for_text(Some("row1\nrow2")));
    }
}
