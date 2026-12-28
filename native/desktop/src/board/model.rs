use std::{collections::BTreeSet, sync::Arc};

use crate::{
    session::{Message, Session},
    ui::Theme,
};

pub(super) const BOARD_STATUS_DEFAULT_LIMIT: usize = 8;
pub(super) const ROOMY_LIVE_ROWS: usize = 6;
pub(super) const LONG_COMMAND_CHARS: usize = 72;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum BoardSectionId {
    Git,
    Agents,
    Terminals,
    Status,
    Artifacts,
}

impl BoardSectionId {
    pub(super) const DEFAULT_ORDER: [Self; 5] = [
        Self::Git,
        Self::Agents,
        Self::Terminals,
        Self::Status,
        Self::Artifacts,
    ];

    pub(super) fn index(self) -> usize {
        match self {
            Self::Git => 0,
            Self::Agents => 1,
            Self::Terminals => 2,
            Self::Status => 3,
            Self::Artifacts => 4,
        }
    }

    pub(super) fn title(self, t: Theme) -> &'static str {
        match self {
            Self::Git => "Git",
            Self::Agents => t.tr("Agents", "智能体"),
            Self::Terminals => t.tr("Terminals", "终端"),
            Self::Status => t.tr("Status", "状态"),
            Self::Artifacts => t.tr("Artifacts", "产物"),
        }
    }
}
pub(super) fn move_visible_section(
    full_order: &mut Vec<BoardSectionId>,
    visible: &[BoardSectionId],
    from_vis: usize,
    to_vis: usize,
) -> bool {
    if from_vis == to_vis || from_vis >= visible.len() || to_vis >= visible.len() {
        return false;
    }
    let moved_id = visible[from_vis];
    let target_id = visible[to_vis];
    let Some(full_from) = full_order.iter().position(|&id| id == moved_id) else {
        return false;
    };
    let Some(full_to) = full_order.iter().position(|&id| id == target_id) else {
        return false;
    };
    if full_from == full_to {
        return false;
    }
    let item = full_order.remove(full_from);
    full_order.insert(full_to, item);
    true
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ProjectCardRowMetrics {
    pub(super) row_width: f32,
    pub(super) row_gap: f32,
    pub(super) tags_gap: f32,
    pub(super) mark_width: f32,
    pub(super) name_natural: f32,
    pub(super) scope_width: f32,
    pub(super) branch_width: f32,
    pub(super) end_width: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ProjectCardRowLayout {
    pub(super) wrap_tags: bool,
    pub(super) overflow_px: u32,
}

pub(super) fn compute_project_card_row_layout(
    metrics: ProjectCardRowMetrics,
) -> ProjectCardRowLayout {
    let tags_width = if metrics.branch_width > 0.0 {
        (metrics.scope_width + metrics.tags_gap + metrics.branch_width).ceil()
    } else {
        metrics.scope_width.ceil()
    };
    let inline_gap_total = (metrics.row_gap * 3.0).ceil();
    let wrapped_gap_total = (metrics.row_gap * 2.0).ceil();
    let fits_inline = metrics.mark_width
        + metrics.name_natural
        + tags_width
        + metrics.end_width
        + inline_gap_total
        <= metrics.row_width;
    let wrap_tags = !fits_inline;
    let available_for_name = if wrap_tags {
        (metrics.row_width - metrics.mark_width - metrics.end_width - wrapped_gap_total).max(0.0)
    } else {
        (metrics.row_width - metrics.mark_width - tags_width - metrics.end_width - inline_gap_total)
            .max(0.0)
    };
    let overflow_px = (metrics.name_natural - available_for_name).ceil().max(0.0) as u32;
    ProjectCardRowLayout {
        wrap_tags,
        overflow_px,
    }
}

pub(super) fn estimate_text_px(text: &str, font_px: f32) -> f32 {
    let mut units = 0.0_f32;
    for ch in text.chars() {
        units += if ch.is_ascii() { 0.56 } else { 1.02 };
    }
    (units * font_px).ceil()
}

pub(super) fn shorten_display_path(raw: &str) -> String {
    let normalized = raw.replace('\\', "/");
    for prefix in ["/Users/", "/home/"] {
        if let Some(rest) = normalized.strip_prefix(prefix) {
            if let Some((_, tail)) = rest.split_once('/') {
                return format!("~/{tail}");
            }
            if !rest.is_empty() {
                return "~".to_string();
            }
        }
    }
    raw.to_string()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ContextLevel {
    Ok,
    Warn,
    Full,
}

pub(super) fn classify_context_level(percent: u8) -> ContextLevel {
    if percent >= 95 {
        ContextLevel::Full
    } else if percent >= 80 {
        ContextLevel::Warn
    } else {
        ContextLevel::Ok
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlanStepState {
    Pending,
    InProgress,
    Completed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlanStepItem {
    pub(crate) state: PlanStepState,
    pub(crate) text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlanProgress {
    pub(crate) msg_ix: Option<usize>,
    pub(crate) done: usize,
    pub(crate) total: usize,
    pub(crate) steps: Vec<PlanStepItem>,
}

impl PlanProgress {
    pub(crate) fn parse(msg_ix: Option<usize>, body: &str) -> Option<Self> {
        let steps: Vec<_> = body
            .lines()
            .filter_map(|line| {
                let text = line.trim().strip_prefix("- ").unwrap_or(line.trim());
                let (mark, label) = text.split_once("] ")?;
                let state = match mark {
                    "[x" | "[X" => PlanStepState::Completed,
                    "[>" => PlanStepState::InProgress,
                    "[ " => PlanStepState::Pending,
                    _ => return None,
                };
                (!label.trim().is_empty()).then(|| PlanStepItem {
                    state,
                    text: label.trim().into(),
                })
            })
            .collect();
        (!steps.is_empty()).then(|| Self {
            msg_ix,
            done: steps
                .iter()
                .filter(|s| s.state == PlanStepState::Completed)
                .count(),
            total: steps.len(),
            steps,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RunState {
    Waiting,
    Allowed,
    Rejected,
    Running,
    Recorded,
    Exit(i32),
    Failed,
    Stopped,
}

impl RunState {
    pub(super) fn live(self) -> bool {
        matches!(self, Self::Waiting | Self::Running)
    }
    pub(super) fn failed(self) -> bool {
        matches!(self, Self::Failed) || matches!(self, Self::Exit(code) if code != 0)
    }

    // The preview adapter carries text, not a structured completion or exit status.
    fn tool(body: &str, running: bool, tail: bool) -> Self {
        match body.trim() {
            "Failed" => Self::Failed,
            "Cancelled" | "Canceled" => Self::Stopped,
            "Running..." | "Running…" if running => Self::Running,
            "" if running && tail => Self::Running,
            text if text.starts_with("Command was terminated by signal or canceled.") => {
                Self::Stopped
            }
            text => match parse_exit_code(text) {
                Some(code) => Self::Exit(code),
                None if text.starts_with("Error:") || text.starts_with("error:") => Self::Failed,
                None => Self::Recorded,
            },
        }
    }

    pub(super) fn label(self, t: Theme) -> String {
        match self {
            Self::Waiting => t.tr("Wait", "待答"),
            Self::Allowed => t.tr("Allowed", "已允许"),
            Self::Rejected => t.tr("Denied", "已拒绝"),
            Self::Running => t.tr("Live", "运行"),
            Self::Recorded => t.tr("Recorded", "已记录"),
            Self::Exit(code) => return format!("{} {code}", t.tr("Exit", "退出码")),
            Self::Failed => t.tr("Failed", "失败"),
            Self::Stopped => t.tr("Stopped", "已停止"),
        }
        .into()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Agent {
    pub(super) title: String,
    pub(super) subtitle: String,
    pub(super) state: RunState,
    pub(super) permission: bool,
}

fn subagent(title: &str) -> Option<&str> {
    let title = title.trim();
    if let Some(task) = title.strip_suffix(" (subagent)") {
        return Some(task);
    }
    let lower = title.to_ascii_lowercase();
    for prefix in [
        "invoke_subagent",
        "subagent",
        "start_session",
        "delegate",
        "run subagent",
        "子智能体",
    ] {
        if let Some(rest) = lower.strip_prefix(prefix)
            && (rest.is_empty() || rest.starts_with([':', '·', '-', ' ', '(']))
        {
            let name = title[prefix.len()..]
                .trim_start_matches([':', '·', '-', ' ', '('])
                .trim_end_matches(')')
                .trim();
            return Some(if name.is_empty() { title } else { name });
        }
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CommandRunKind {
    Shell,
    Monitor,
    Timer,
    Cron,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Command {
    pub(super) command: String,
    pub(super) output: Arc<str>,
    pub(super) state: RunState,
    pub(super) kind: CommandRunKind,
}

fn parse_command(title: &str) -> Option<(CommandRunKind, &str)> {
    let title = title.trim();
    let lower = title.to_ascii_lowercase();
    let (verb, rest) = lower.split_once([' ', ':', '('])?;
    let kind = match verb {
        "timer" | "定时" | "schedule" if !rest.contains("cron") => CommandRunKind::Timer,
        "cron" | "schedule" => CommandRunKind::Cron,
        "watch" | "monitor" | "监听" => CommandRunKind::Monitor,
        "run" | "bash" | "exec" | "shell" | "$" | "运行" | "执行" => {
            let command = title[verb.len()..]
                .trim_start_matches([' ', ':'])
                .trim_matches('`');
            return (!command.is_empty()).then_some((CommandRunKind::Shell, command));
        }
        "pnpm" | "npm" | "npx" | "yarn" | "bun" | "cargo" | "rustc" | "rustfmt" | "git"
        | "node" | "python" | "python3" | "pytest" | "vitest" | "pwsh" | "powershell" | "sh"
        | "make" | "go" | "ls" | "rg" => CommandRunKind::Shell,
        _ => return None,
    };
    Some((kind, title))
}

fn fenced_output(text: &str) -> Option<&str> {
    let (_, body) = text.split_once("```")?;
    let (lang, content) = body.split_once('\n')?;
    if !lang.trim().is_empty() && !matches!(lang.trim(), "shell" | "bash" | "text" | "console") {
        return None;
    }
    content.trim_end_matches(['\r', '\n']).strip_suffix("```")
}

impl Command {
    fn parse(title: &str, body: &str, running: bool, tail: bool) -> Option<Self> {
        let (kind, command) = parse_command(title)?;
        let text = body.trim();
        let is_input = text == command
            || (text.starts_with('{')
                && text.ends_with('}')
                && serde_json::from_str::<serde_json::Value>(text)
                    .ok()
                    .is_some_and(|input| {
                        ["command", "CommandLine"]
                            .iter()
                            .any(|field| input.get(field).and_then(|v| v.as_str()) == Some(command))
                    }));
        let content = if is_input {
            ""
        } else {
            fenced_output(body).unwrap_or(body)
        };
        let state = RunState::tool(content, running, tail);
        let output = if matches!(
            content.trim(),
            "Running..." | "Running…" | "Cancelled" | "Canceled" | "Failed"
        ) {
            ""
        } else {
            content
        };
        Some(Self {
            command: command.to_owned(),
            kind,
            output: output.into(),
            state,
        })
    }
}

pub(super) fn title_for_command(command: &str) -> String {
    let first = command.lines().next().unwrap_or(command).trim();
    if first.chars().nth(LONG_COMMAND_CHARS).is_some() {
        let prefix: String = first.chars().take(LONG_COMMAND_CHARS - 1).collect();
        format!("{prefix}…")
    } else {
        first.to_string()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GitHubRefKind {
    Pull,
    Issue,
    Stack,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct GitHubReference {
    pub(super) kind: GitHubRefKind,
    pub(super) owner: String,
    pub(super) repo: String,
    pub(super) number: u64,
    pub(super) url: String,
}

impl GitHubReference {
    pub(super) fn canonical_key(&self) -> String {
        let scope = if self.kind == GitHubRefKind::Stack {
            "stack:"
        } else {
            ""
        };
        format!(
            "{scope}{}/{}#{}",
            self.owner.to_ascii_lowercase(),
            self.repo.to_ascii_lowercase(),
            self.number
        )
    }

    pub(super) fn display_num(&self) -> String {
        if self.kind == GitHubRefKind::Stack {
            format!("Stack #{}", self.number)
        } else {
            format!("#{}", self.number)
        }
    }
}

fn is_slug_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.')
}

pub(super) fn parse_github_url(raw: &str) -> Option<GitHubReference> {
    let trimmed = raw
        .trim()
        .trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '>', '"', '\'']);
    let rest = trimmed
        .strip_prefix("https://github.com/")
        .or_else(|| trimmed.strip_prefix("https://www.github.com/"))
        .or_else(|| trimmed.strip_prefix("github.com/"))?;
    let mut parts = rest.split('/');
    let owner = parts.next()?;
    let repo = parts.next()?;
    let kind_seg = parts.next()?;
    let num_seg = parts.next()?;
    if owner.is_empty()
        || repo.is_empty()
        || matches!(owner, "." | "..")
        || matches!(repo, "." | "..")
        || !owner.chars().all(is_slug_char)
        || !repo.chars().all(is_slug_char)
    {
        return None;
    }
    let kind = match kind_seg {
        "pull" | "pulls" => GitHubRefKind::Pull,
        "issues" | "issue" => GitHubRefKind::Issue,
        "stack" | "stacks" => GitHubRefKind::Stack,
        _ => return None,
    };
    let digits = num_seg.split(['?', '#']).next()?;
    if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let number = digits.parse::<u64>().ok().filter(|&n| n > 0)?;
    let path_seg = match kind {
        GitHubRefKind::Pull => "pull",
        GitHubRefKind::Issue => "issues",
        GitHubRefKind::Stack => "stack",
    };
    let url = format!("https://github.com/{owner}/{repo}/{path_seg}/{number}");
    Some(GitHubReference {
        kind,
        owner: owner.to_string(),
        repo: repo.to_string(),
        number,
        url,
    })
}
pub(super) fn extract_github_references_in_text(text: &str) -> Vec<GitHubReference> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();

    for raw_tok in text.split(|ch: char| ch.is_whitespace() || "()[]<>\"`，。：；、".contains(ch))
    {
        let tok =
            raw_tok.trim_matches(['(', ')', '[', ']', '<', '>', '"', '\'', '`', ',', ';', '.']);
        if tok.contains("github.com/")
            && let Some(r) = parse_github_url(tok)
            && seen.insert(r.canonical_key())
        {
            out.push(r);
            continue;
        }
        // Schemeless `owner/repo#123` shorthand matching `schemelessGitHubLinks`.
        if let Some((lhs, rhs)) = tok.split_once('#')
            && let Some((owner, repo)) = lhs.split_once('/')
            && !owner.is_empty()
            && !repo.is_empty()
            && !matches!(owner, "." | "..")
            && !matches!(repo, "." | "..")
            && !owner.contains('/')
            && !repo.contains('/')
            && owner.chars().all(is_slug_char)
            && repo.chars().all(is_slug_char)
        {
            let digits: String = rhs.chars().take_while(char::is_ascii_digit).collect();
            if digits.len() == rhs.len()
                && let Ok(number) = digits.parse::<u64>()
                && number > 0
            {
                let r = GitHubReference {
                    kind: GitHubRefKind::Issue,
                    owner: owner.to_string(),
                    repo: repo.to_string(),
                    number,
                    url: format!("https://github.com/{owner}/{repo}/issues/{number}"),
                };
                if seen.insert(r.canonical_key()) {
                    out.push(r);
                }
            }
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BoardArtifactKind {
    Document,
    Slides,
    Sheet,
    Web,
    Canvas,
}

impl BoardArtifactKind {
    pub(super) fn icon_name(self) -> &'static str {
        match self {
            Self::Document => "File01Icon",
            Self::Slides => "Presentation01Icon",
            Self::Sheet => "GridTableIcon",
            Self::Web => "BrowserIcon",
            Self::Canvas => "PaintBoardIcon",
        }
    }
}
fn is_artifact_tool(title: &str) -> Option<(bool, String)> {
    let trimmed = title.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("delete_artifact") || lower.starts_with("remove_artifact") {
        let rest = trimmed
            .split_once([':', ' ', '·'])
            .map_or("", |(_, r)| r.trim());
        return Some((true, rest.to_string()));
    }
    for prefix in [
        "create_artifact",
        "update_artifact",
        "write_artifact",
        "artifact:",
        "产物:",
    ] {
        if lower.starts_with(prefix) || trimmed.starts_with(prefix) {
            let rest = trimmed[prefix.len()..]
                .trim_start_matches([':', '·', '-', ' '])
                .trim();
            return Some((false, rest.to_string()));
        }
    }
    None
}

fn infer_artifact_kind(title: &str) -> BoardArtifactKind {
    let lower = title.to_ascii_lowercase();
    if lower.contains("deck")
        || lower.contains("slide")
        || title.contains("演示")
        || title.contains("幻灯片")
    {
        BoardArtifactKind::Slides
    } else if lower.contains("sheet")
        || lower.contains("matrix")
        || lower.contains("csv")
        || title.contains("表")
    {
        BoardArtifactKind::Sheet
    } else if lower.contains("canvas") || title.contains("画布") {
        BoardArtifactKind::Canvas
    } else if lower.contains("page") || lower.contains("html") || title.contains("网页") {
        BoardArtifactKind::Web
    } else {
        BoardArtifactKind::Document
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Entry {
    LastPrompt,
    Plan(PlanProgress),
    Agent(Agent),
    Command(Command),
    Reference(GitHubReference),
    Artifact { name: String, deleted: bool },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct IndexedEntry {
    pub(super) msg_ix: usize,
    pub(super) item: Entry,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Revision {
    pub(super) session: usize,
    pub(super) len: usize,
    history: u64,
    tail: u64,
    running: bool,
}

impl Revision {
    pub(super) fn new(id: usize, s: &Session) -> Self {
        Self {
            session: id,
            len: s.messages.len(),
            history: s.history_revision,
            tail: s.tail_revision,
            running: s.running,
        }
    }

    pub(super) fn first_changed(self, prev: Option<Self>) -> usize {
        match prev {
            Some(old)
                if old.session == self.session
                    && old.history == self.history
                    && old.len <= self.len
                    && old.running == self.running =>
            {
                old.len.saturating_sub(1)
            }
            _ => 0,
        }
    }
}

pub(super) fn index_messages(
    from: usize,
    messages: &[Message],
    running: bool,
) -> Vec<IndexedEntry> {
    let mut entries = Vec::new();
    for (offset, message) in messages.iter().enumerate() {
        let msg_ix = from + offset;
        let tail = offset + 1 == messages.len();
        let mut push = |item| entries.push(IndexedEntry { msg_ix, item });
        let text = match message {
            Message::User(text) => {
                push(Entry::LastPrompt);
                text
            }
            Message::Assistant(text) => text,
            Message::Tool { title, body, .. } => {
                if title.eq_ignore_ascii_case("plan") || title == "计划" {
                    if let Some(plan) = PlanProgress::parse(Some(msg_ix), body) {
                        push(Entry::Plan(plan));
                    }
                } else if let Some(name) = subagent(title) {
                    push(Entry::Agent(Agent {
                        title: name.into(),
                        subtitle: last_line(body).unwrap_or_default(),
                        state: RunState::tool(body, running, tail),
                        permission: false,
                    }));
                } else if let Some((deleted, name)) = is_artifact_tool(title) {
                    if !name.is_empty()
                        && matches!(
                            RunState::tool(body, running, tail),
                            RunState::Recorded | RunState::Exit(0)
                        )
                    {
                        push(Entry::Artifact { name, deleted });
                    }
                } else if let Some(cmd) = Command::parse(title, body, running, tail) {
                    push(Entry::Command(cmd));
                }
                body
            }
            Message::Permission {
                title,
                detail,
                approved,
            } => {
                let state = match approved {
                    None => RunState::Waiting,
                    Some(true) => RunState::Allowed,
                    Some(false) => RunState::Rejected,
                };
                push(Entry::Agent(Agent {
                    title: title.clone(),
                    subtitle: detail
                        .lines()
                        .map(str::trim)
                        .find(|s| !s.is_empty())
                        .unwrap_or("")
                        .into(),
                    state,
                    permission: true,
                }));
                // Permission text includes the request even after approval. Only the output
                // attached by the host can establish a separate command record.
                if *approved == Some(true)
                    && fenced_output(detail).is_some()
                    && let Some(cmd) = Command::parse(title, detail, false, false)
                {
                    push(Entry::Command(cmd));
                }
                detail
            }
            Message::Marker { .. } | Message::Subagent { .. } | Message::Deck => continue,
        };
        if text.contains("github.com/") || text.contains('#') {
            for reference in extract_github_references_in_text(text) {
                push(Entry::Reference(reference));
            }
        }
    }
    entries
}

pub(super) fn artifact_icon(title: &str) -> &'static str {
    infer_artifact_kind(title).icon_name()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AnsiTone {
    Red,
    Green,
    Yellow,
    Blue,
    Dim,
    Bold,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AnsiRun {
    pub(super) text: String,
    pub(super) tone: Option<AnsiTone>,
}

pub(super) fn ansi_runs(input: &str) -> Vec<AnsiRun> {
    if !input.contains('\x1b') {
        return if input.is_empty() {
            Vec::new()
        } else {
            vec![AnsiRun {
                text: input.to_string(),
                tone: None,
            }]
        };
    }

    let mut out = Vec::new();
    let mut current_tone: Option<AnsiTone> = None;
    let mut buf = String::new();
    let bytes = input.as_bytes();
    let mut i = 0;

    let flush = |buf: &mut String, tone: Option<AnsiTone>, out: &mut Vec<AnsiRun>| {
        if !buf.is_empty() {
            out.push(AnsiRun {
                text: std::mem::take(buf),
                tone,
            });
        }
    };

    while i < bytes.len() {
        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            flush(&mut buf, current_tone, &mut out);
            i += 2;
            let start = i;
            while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                i += 1;
            }
            if i < bytes.len() {
                let final_byte = bytes[i];
                let params = &input[start..i];
                i += 1;
                if final_byte == b'm' {
                    if params.is_empty() {
                        current_tone = None;
                    } else {
                        for code in params.split(';') {
                            match code {
                                "0" | "39" | "22" => current_tone = None,
                                "1" => current_tone = Some(AnsiTone::Bold),
                                "2" | "90" => current_tone = Some(AnsiTone::Dim),
                                "31" | "91" => current_tone = Some(AnsiTone::Red),
                                "32" | "92" => current_tone = Some(AnsiTone::Green),
                                "33" | "93" => current_tone = Some(AnsiTone::Yellow),
                                "34" | "94" | "36" | "96" => current_tone = Some(AnsiTone::Blue),
                                _ => {}
                            }
                        }
                    }
                }
            }
            continue;
        }
        let ch = input[i..].chars().next().unwrap_or('\0');
        buf.push(ch);
        i += ch.len_utf8().max(1);
    }
    flush(&mut buf, current_tone, &mut out);
    out
}

pub(super) fn strip_ansi(text: &str) -> String {
    if !text.contains('\x1b') {
        return text.to_string();
    }
    ansi_runs(text).into_iter().map(|r| r.text).collect()
}

pub(super) fn last_line(output: &str) -> Option<String> {
    let plain = strip_ansi(&output[output.ceil_char_boundary(output.len().saturating_sub(8192))..]);
    plain
        .split(['\r', '\n'])
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LogLineLevel {
    Normal,
    Warn,
    Error,
}

pub(super) fn classify_log_line(raw_line: &str) -> LogLineLevel {
    let plain = strip_ansi(raw_line);
    let trimmed = plain.trim();
    if trimmed.is_empty() {
        return LogLineLevel::Normal;
    }
    let lower = trimmed.to_ascii_lowercase();
    let has_error = [
        "error:",
        "fatal:",
        "exception:",
        "traceback",
        "panic:",
        "failed:",
        "err_",
        "✗",
        "✖",
        "× error",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
        || parse_nonzero_exit_line(&lower);
    if has_error {
        return LogLineLevel::Error;
    }
    let has_warn = [
        "warning:",
        "warn ",
        "warn:",
        "[warn]",
        "deprecated",
        "stopped by user",
        "terminated by signal",
    ]
    .iter()
    .any(|kw| lower.contains(kw));
    if has_warn {
        return LogLineLevel::Warn;
    }
    LogLineLevel::Normal
}

fn parse_nonzero_exit_line(lower: &str) -> bool {
    parse_exit_code(lower).is_some_and(|code| code != 0)
}

fn parse_exit_code(text: &str) -> Option<i32> {
    // Limit inference to a standalone status line. A command can print arbitrary prose.
    let line = text
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())?
        .trim()
        .to_ascii_lowercase();
    [
        "exited with code ",
        "process exited with code ",
        "exit code ",
        "exit status ",
        "退出码 ",
    ]
    .iter()
    .find_map(|prefix| line.strip_prefix(prefix)?.trim().parse().ok())
}

pub(super) fn format_byte_size(bytes: usize) -> String {
    if bytes == 0 {
        return "0 B".to_string();
    }
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    if bytes < 1024 * 1024 {
        return format!("{:.1} KB", bytes as f64 / 1024.0);
    }
    format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
}

pub(super) fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

pub(super) fn format_short_duration(ms: u64) -> String {
    let secs = ms / 1000;
    if secs < 1 {
        return "<1s".to_string();
    }
    if secs < 60 {
        return format!("{secs}s");
    }
    let mins = secs / 60;
    let rem_s = secs % 60;
    if mins < 60 {
        return if rem_s == 0 {
            format!("{mins}m")
        } else {
            format!("{mins}m {rem_s}s")
        };
    }
    let hours = mins / 60;
    let rem_m = mins % 60;
    if rem_m == 0 {
        format!("{hours}h")
    } else {
        format!("{hours}h {rem_m}m")
    }
}

pub(super) fn format_task_metric(
    started_at: u64,
    ended_at: Option<u64>,
    fire_at: Option<u64>,
    running: bool,
    now_ms: u64,
) -> Option<String> {
    if running && let Some(target) = fire_at {
        let remaining = target.saturating_sub(now_ms);
        return Some(format!("in {}", format_short_duration(remaining)));
    }
    if started_at == 0 {
        return None;
    }
    let end = if running { now_ms } else { ended_at? };
    Some(format_short_duration(end.saturating_sub(started_at)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(title: &str, body: &str) -> Message {
        Message::Tool {
            title: title.into(),
            body: body.into(),
            info: None,
            expanded: false,
        }
    }

    #[test]
    fn permission_is_not_a_command_result() {
        let approval = |approved, detail: &str| Message::Permission {
            title: "Run pnpm lint --fix".into(),
            detail: detail.into(),
            approved,
        };
        let entries = index_messages(
            4,
            &[
                approval(None, "lint package"),
                approval(Some(true), "pnpm lint --fix"),
                approval(Some(false), "pnpm lint --fix"),
                approval(
                    Some(true),
                    "request\n\n```\n$ pnpm lint --fix\r\nchecked\r\n```",
                ),
            ],
            false,
        );
        let states = entries
            .iter()
            .filter_map(|item| match &item.item {
                Entry::Agent(agent) => Some(agent.state),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            states,
            [
                RunState::Waiting,
                RunState::Allowed,
                RunState::Rejected,
                RunState::Allowed
            ]
        );
        let commands = entries
            .iter()
            .filter_map(|item| match &item.item {
                Entry::Command(cmd) => Some((item.msg_ix, cmd)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].0, 7);
        let cmd = commands[0].1;
        assert_eq!(cmd.state, RunState::Recorded);
        assert_eq!(cmd.command, "pnpm lint --fix");
        assert_eq!(&*cmd.output, "$ pnpm lint --fix\r\nchecked\r\n");
    }

    #[test]
    fn streamed_commands_need_explicit_exit_codes() {
        let entries = index_messages(
            0,
            &[
                tool("Read src/a.ts", "exit code 0"),
                tool("Run ls src", "```\n$ ls src\r\nfile.ts\r\n```"),
                tool("pnpm test", "test with exit code 0"),
                tool("Run cargo test", "Failed"),
                tool("Run git status", "Cancelled"),
                tool("Run pnpm build", "error text\nexit code 1"),
                tool("Run cargo check", "Process exited with code 0"),
                tool("Run npm run dev", r#"{"command":"npm run dev"}"#),
            ],
            true,
        );
        let commands = entries
            .iter()
            .filter_map(|item| match &item.item {
                Entry::Command(cmd) => Some(cmd),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            commands.iter().map(|cmd| cmd.state).collect::<Vec<_>>(),
            [
                RunState::Recorded,
                RunState::Recorded,
                RunState::Failed,
                RunState::Stopped,
                RunState::Exit(1),
                RunState::Exit(0),
                RunState::Running
            ]
        );
        assert_eq!(&*commands[0].output, "$ ls src\r\nfile.ts\r\n");
        assert!(commands[6].output.is_empty());
    }

    #[test]
    fn reference_urls_are_canonicalized_without_query_or_fragment() {
        let refs = extract_github_references_in_text(
            "参考：[PR](https://github.com/Fox/Kettu/pull/12/files?x=1#note)，fox/kettu#12 \n https://github.com/fox/kettu/issues/4?x=1#example",
        );
        assert_eq!(refs.len(), 2);
        assert_eq!(refs[0].url, "https://github.com/Fox/Kettu/pull/12");
        assert_eq!(refs[1].url, "https://github.com/fox/kettu/issues/4");
        for invalid in [
            "https://github.com.example/a/b/pull/1",
            "https://github.com/a/b/pull/1abc",
            "https://github.com/../b/issues/1",
            "https://github.com/a/b/issues/0",
        ] {
            assert!(parse_github_url(invalid).is_none());
        }
    }

    #[test]
    fn project_card_wraps_tags_before_clipping_title() {
        let mut metrics = ProjectCardRowMetrics {
            row_width: 400.,
            row_gap: 7.,
            tags_gap: 6.,
            mark_width: 22.,
            name_natural: 100.,
            scope_width: 65.,
            branch_width: 90.,
            end_width: 74.,
        };
        assert!(!compute_project_card_row_layout(metrics).wrap_tags);
        metrics.row_width = 300.;
        assert_eq!(
            compute_project_card_row_layout(metrics),
            ProjectCardRowLayout {
                wrap_tags: true,
                overflow_px: 0
            }
        );
        metrics.row_width = 175.;
        assert!(compute_project_card_row_layout(metrics).overflow_px > 0);
    }

    #[test]
    fn incremental_index_restarts_after_history_rewrite() {
        let mut s = Session::new(
            String::new(),
            "review",
            "CodexMark",
            vec![
                Message::User("run".into()),
                tool("Run cargo check", "Running..."),
            ],
        );
        let original = Revision::new(0, &s);
        s.invalidate_messages(1);
        let tail = Revision::new(0, &s);
        assert_ne!(tail, original);
        assert_eq!(tail.first_changed(Some(original)), 1);
        s.append([Message::Assistant("text".into())]);
        assert_eq!(Revision::new(0, &s).first_changed(Some(tail)), 1);
        s.invalidate_messages(0);
        assert_eq!(Revision::new(0, &s).first_changed(Some(tail)), 0);
        assert_eq!(Revision::new(1, &s).first_changed(Some(tail)), 0);
    }

    #[test]
    fn task_duration_and_countdown_metrics_format_cleanly() {
        assert_eq!(format_short_duration(400), "<1s");
        assert_eq!(format_short_duration(12_000), "12s");
        assert_eq!(format_short_duration(125_000), "2m 5s");
        assert_eq!(format_short_duration(3_660_000), "1h 1m");
        assert_eq!(
            format_task_metric(1000, None, Some(61_000), true, 11_000),
            Some("in 50s".into())
        );
        assert_eq!(
            format_task_metric(1000, Some(16_000), None, false, 99_000),
            Some("15s".into())
        );
        assert_eq!(format_task_metric(0, None, None, true, 99_000), None);
    }
}
