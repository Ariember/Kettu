//! New session's Git workspace selector in the composer tray: work on a local
//! branch (with immediate switching or branch creation) or start in a new Git
//! worktree cut from a chosen base branch with an auto or custom branch name.
use std::collections::{HashMap, HashSet};

use gpui::{
    Anchor, App, Context, Div, Entity, FontWeight, MouseButton, MouseDownEvent, Subscription,
    Window, div, prelude::*, px,
};
use gpui_component::{
    Sizable as _,
    input::{Input, InputEvent, InputState},
    tooltip::Tooltip,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{ComposerMenu, inset_ring};
use crate::{
    Workbench,
    host::live::Status as LiveStatus,
    ui::{Theme, col, icon, row},
};

const DEFAULT_BRANCH_TEMPLATE: &str = "kettu/{slug}";
const EXAMPLE_SLUG: &str = "fix-rss-feed-dates";
const MAX_BRANCH_LENGTH: usize = 100;
const MAX_BRANCH_TEMPLATE_LENGTH: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct CreateWorktree {
    pub base: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SessionWorktree {
    pub branch: String,
    pub path: String,
    #[serde(default)]
    pub cwd: Option<String>,
    pub base: String,
    pub state: String,
}

#[derive(Debug, PartialEq, Eq)]
enum LexicalRoot {
    Posix,
    WinDrive(u8),
    WinUnc(String, String),
}

#[derive(Debug, PartialEq, Eq)]
struct LexicalWorktreePath {
    root: LexicalRoot,
    segments: Vec<String>,
}

/// Parses an absolute lexical worktree path without disk I/O, preserving both
/// POSIX fixtures and Win32 drive/UNC separator and case-folding semantics.
/// Rejects relative paths, control characters, `..` traversal, and bare roots.
fn parse_lexical_worktree_path(raw: &str) -> Option<LexicalWorktreePath> {
    if raw.trim().is_empty() || raw.chars().any(char::is_control) {
        return None;
    }

    let (root, rest, win32) = if let Some(after_unc) = raw.strip_prefix(r"\\?\UNC\") {
        parse_unc_root(after_unc)?
    } else if let Some(after_ext) = raw.strip_prefix(r"\\?\") {
        parse_win_drive_root(after_ext)?
    } else if let Some(after_unc) = raw.strip_prefix(r"\\").or_else(|| raw.strip_prefix("//")) {
        parse_unc_root(after_unc)?
    } else if let Some(drive) = parse_win_drive_root(raw) {
        drive
    } else {
        (LexicalRoot::Posix, raw.strip_prefix('/')?, false)
    };

    let mut segments = Vec::new();
    let seps: &[char] = if win32 { &['\\', '/'] } else { &['/'] };
    for part in rest.split(seps) {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return None;
        }
        if win32 {
            segments.push(part.to_lowercase());
        } else {
            segments.push(part.to_owned());
        }
    }
    if segments.is_empty() {
        return None;
    }
    Some(LexicalWorktreePath { root, segments })
}

fn parse_win_drive_root(s: &str) -> Option<(LexicalRoot, &str, bool)> {
    let bytes = s.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        Some((
            LexicalRoot::WinDrive(bytes[0].to_ascii_lowercase()),
            &s[3..],
            true,
        ))
    } else {
        None
    }
}

fn parse_unc_root(after_prefix: &str) -> Option<(LexicalRoot, &str, bool)> {
    let server_end = after_prefix.find(['\\', '/'])?;
    let server = &after_prefix[..server_end];
    if server.is_empty() || matches!(server, "." | "..") {
        return None;
    }
    let after_server = &after_prefix[server_end + 1..];
    let (share, rest) = match after_server.find(['\\', '/']) {
        Some(idx) => (&after_server[..idx], &after_server[idx + 1..]),
        None => (after_server, ""),
    };
    if share.is_empty() || matches!(share, "." | "..") {
        return None;
    }
    Some((
        LexicalRoot::WinUnc(server.to_lowercase(), share.to_lowercase()),
        rest,
        true,
    ))
}

fn is_cwd_within_worktree(cwd: &str, worktree_path: &str) -> bool {
    let (Some(cand), Some(base)) = (
        parse_lexical_worktree_path(cwd),
        parse_lexical_worktree_path(worktree_path),
    ) else {
        return false;
    };
    cand.root == base.root
        && cand.segments.len() >= base.segments.len()
        && cand.segments[..base.segments.len()] == base.segments[..]
}

impl SessionWorktree {
    pub(crate) fn is_unreadable(&self) -> bool {
        self.branch.trim().is_empty()
            || self.branch.chars().any(char::is_control)
            || parse_lexical_worktree_path(&self.path).is_none()
            || self
                .cwd
                .as_deref()
                .is_some_and(|cwd| !is_cwd_within_worktree(cwd, &self.path))
    }

    pub(crate) fn ready_folder(&self) -> Option<&str> {
        if self.state != "ready" || self.is_unreadable() {
            return None;
        }
        Some(self.cwd.as_deref().unwrap_or(self.path.as_str()))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Where {
    #[default]
    Local,
    Worktree,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Page {
    #[default]
    Home,
    LocalBranch,
    Base,
    Name,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ProjectWorkspaceOverride {
    #[default]
    Inherit,
    Local,
    Worktree,
}

impl ProjectWorkspaceOverride {
    fn from_wire(value: &str) -> Self {
        match value {
            "local" => Self::Local,
            "worktree" => Self::Worktree,
            _ => Self::Inherit,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RepoWorkspace {
    pub branch: Option<String>,
    pub oid: Option<String>,
    pub detached: bool,
    pub default_branch: Option<String>,
    pub uncommitted: usize,
    pub branch_template: String,
    pub default_workspace: ProjectWorkspaceOverride,
    pub template_failed: bool,
}

impl RepoWorkspace {
    pub(crate) fn current_base(&self) -> Option<&str> {
        self.branch.as_deref().or(self.oid.as_deref())
    }

    pub(crate) fn local_label(&self) -> Option<String> {
        let current = self.current_base()?;
        if self.branch.is_none() && self.oid.as_deref() == Some(current) {
            Some(short_oid(current).to_owned())
        } else {
            Some(current.to_owned())
        }
    }

    pub(crate) fn is_detached(&self) -> bool {
        self.branch.is_none() && (self.detached || self.oid.is_some())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WorkspaceSnapshot {
    Empty,
    Stale,
    Repo(RepoWorkspace),
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LocalBranch {
    pub name: String,
    pub current: bool,
    pub oid: Option<String>,
    pub committed_at: Option<i64>,
    #[serde(default)]
    pub in_worktree: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteBranch {
    pub name: String,
    pub oid: String,
    pub committed_at: Option<i64>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkspaceBranches {
    pub branches: Vec<LocalBranch>,
    pub remote_branches: Vec<RemoteBranch>,
    #[serde(default)]
    pub omitted: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SwitchFailureKind {
    Busy,
    LocalChanges,
    Exists,
    Failed,
}

impl SwitchFailureKind {
    fn from_wire(value: &str) -> Self {
        match value {
            "busy" => Self::Busy,
            "localChanges" => Self::LocalChanges,
            "exists" => Self::Exists,
            _ => Self::Failed,
        }
    }

    fn message(self, branch: &str, create: bool, t: Theme) -> String {
        match self {
            Self::Busy => t
                .tr(
                    "Another Git operation is already running.",
                    "另一个 Git 操作正在进行中。",
                )
                .to_owned(),
            Self::LocalChanges => {
                if t.zh {
                    format!("当前有未提交的本地更改，无法切换到“{branch}”。")
                } else {
                    format!("Local changes would be overwritten by switching to “{branch}”.")
                }
            }
            Self::Exists => {
                if t.zh {
                    format!("分支“{branch}”已存在。")
                } else {
                    format!("Branch “{branch}” already exists.")
                }
            }
            Self::Failed => {
                if create {
                    if t.zh {
                        format!("没能新建并切换到分支“{branch}”。")
                    } else {
                        format!("Couldn't create branch “{branch}”.")
                    }
                } else if t.zh {
                    format!("没能切换到分支“{branch}”。")
                } else {
                    format!("Couldn't switch to branch “{branch}”.")
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SwitchError {
    pub branch: String,
    pub create: bool,
    pub kind: SwitchFailureKind,
    pub suggest_worktree: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TemplatePrefixParts {
    pub editable: bool,
    pub prefix: String,
    pub rest: String,
    pub literal_before_slug: String,
}

pub(crate) fn short_oid(oid: &str) -> &str {
    let end = oid
        .char_indices()
        .nth(7)
        .map_or(oid.len(), |(index, _)| index);
    &oid[..end]
}

fn template_or_default(template: &str) -> &str {
    let trimmed = template.trim();
    if trimmed.is_empty() {
        DEFAULT_BRANCH_TEMPLATE
    } else {
        trimmed
    }
}

fn unknown_placeholder(template: &str) -> Option<&str> {
    let raw = template_or_default(template);
    let mut rest = raw;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            break;
        };
        let inner = &after[..close];
        if !inner.contains('{') && !matches!(inner, "slug" | "type" | "issue") {
            return Some(&rest[open..open + 1 + close + 1]);
        }
        rest = &after[close + 1..];
    }
    None
}

pub(crate) fn fill_branch_template(template: &str, slug: &str, issue: &str) -> Option<String> {
    if unknown_placeholder(template).is_some() {
        return None;
    }
    let issue = issue.trim();
    let mut filled = template_or_default(template).to_owned();
    if issue.is_empty() {
        filled = filled
            .replace("{issue}-", "")
            .replace("-{issue}", "")
            .replace("{issue}", "");
    }
    let mut out = String::with_capacity(filled.len() + slug.len());
    let mut cursor = filled.as_str();
    while let Some(open) = cursor.find('{') {
        out.push_str(&cursor[..open]);
        let after = &cursor[open + 1..];
        let Some(close) = after.find('}') else {
            out.push_str(&cursor[open..]);
            cursor = "";
            break;
        };
        let name = &after[..close];
        match name {
            "slug" => out.push_str(slug),
            "type" => out.push_str("feat"),
            "issue" => out.push_str(issue),
            _ => {
                out.push('{');
                out.push_str(name);
                out.push('}');
            }
        }
        cursor = &after[close + 1..];
    }
    out.push_str(cursor);
    Some(out)
}

pub(crate) fn branch_format_problem(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        return Some("empty");
    }
    if name.starts_with('-') {
        return Some("dash");
    }
    if name == "@" || name == "HEAD" {
        return Some("reserved");
    }
    if name.bytes().any(|b| {
        b <= 0x20 || b == 0x7f || matches!(b, b'~' | b'^' | b':' | b'?' | b'*' | b'[' | b'\\')
    }) {
        return Some("special");
    }
    if name.contains("..") {
        return Some("dots");
    }
    if name.contains("@{") {
        return Some("atBrace");
    }
    if name.starts_with('/') || name.ends_with('/') || name.contains("//") {
        return Some("emptyComponent");
    }
    if name.ends_with('.') {
        return Some("endsDot");
    }
    for component in name.split('/') {
        if component.starts_with('.') {
            return Some("componentDot");
        }
        if component.ends_with(".lock") {
            return Some("componentLock");
        }
    }
    None
}

pub(crate) fn branch_problem(name: &str) -> Option<&'static str> {
    branch_format_problem(name).or_else(|| (name.len() > MAX_BRANCH_LENGTH).then_some("tooLong"))
}

pub(crate) fn branch_template_problem(template: &str) -> Option<&'static str> {
    if template.len() > MAX_BRANCH_TEMPLATE_LENGTH {
        return Some("tooLong");
    }
    if unknown_placeholder(template).is_some() {
        return Some("placeholder");
    }
    for issue in ["", "1"] {
        let filled = fill_branch_template(template, "slug", issue)?;
        if let Some(problem) = branch_problem(&filled) {
            return Some(problem);
        }
    }
    None
}

pub(crate) fn split_branch_template_prefix(template: &str) -> TemplatePrefixParts {
    let raw = template_or_default(template);
    let Some(slug_index) = raw.find("{slug}") else {
        return TemplatePrefixParts {
            editable: false,
            prefix: String::new(),
            rest: raw.to_owned(),
            literal_before_slug: String::new(),
        };
    };
    let head = &raw[..slug_index];
    let Some(slash_index) = head.rfind('/') else {
        let literal_before_slug = if head.is_empty() {
            String::new()
        } else {
            fill_branch_template(head, "", "").unwrap_or_else(|| head.to_owned())
        };
        return TemplatePrefixParts {
            editable: true,
            prefix: String::new(),
            rest: raw.to_owned(),
            literal_before_slug,
        };
    };
    let raw_prefix = &head[..slash_index];
    let between = &head[slash_index + 1..];
    let prefix = if raw_prefix.is_empty() {
        String::new()
    } else {
        fill_branch_template(raw_prefix, "", "").unwrap_or_else(|| raw_prefix.to_owned())
    };
    let literal_before_slug = if between.is_empty() {
        String::new()
    } else {
        fill_branch_template(between, "", "").unwrap_or_else(|| between.to_owned())
    };
    TemplatePrefixParts {
        editable: true,
        prefix,
        rest: raw[slash_index + 1..].to_owned(),
        literal_before_slug,
    }
}

pub(crate) fn apply_branch_template_prefix(template: &str, next_prefix: &str) -> String {
    let parts = split_branch_template_prefix(template);
    if !parts.editable {
        return template_or_default(template).to_owned();
    }
    let clean = next_prefix.trim();
    if clean.is_empty() {
        parts.rest
    } else {
        format!("{clean}/{}", parts.rest)
    }
}

pub(crate) fn slug_frame(template: &str) -> (String, String) {
    let sentinel = "\0";
    let filled =
        fill_branch_template(template, sentinel, "").unwrap_or_else(|| sentinel.to_owned());
    let Some((before, after)) = filled.split_once(sentinel) else {
        return (String::new(), String::new());
    };
    (before.to_owned(), after.replace(sentinel, ""))
}

pub(crate) fn named_branch(template: &str, slug: &str) -> Option<String> {
    let trimmed = slug.trim();
    if trimmed.is_empty() {
        return None;
    }
    fill_branch_template(template, trimmed, "")
}

pub(crate) fn resolve_where(
    manual: Option<Where>,
    project_override: ProjectWorkspaceOverride,
    global_policy: usize,
    remembered: Option<Where>,
) -> Where {
    if let Some(choice) = manual {
        return choice;
    }
    match project_override {
        ProjectWorkspaceOverride::Local => return Where::Local,
        ProjectWorkspaceOverride::Worktree => return Where::Worktree,
        ProjectWorkspaceOverride::Inherit => {}
    }
    match global_policy {
        1 => Where::Worktree,
        2 => remembered.unwrap_or(Where::Local),
        _ => Where::Local,
    }
}

pub(crate) fn should_remember_choice(
    project_override: ProjectWorkspaceOverride,
    global_policy: usize,
) -> bool {
    project_override == ProjectWorkspaceOverride::Inherit && global_policy == 2
}

fn short_ago(timestamp_ms: i64, now_ms: i64, t: Theme) -> String {
    let diff_secs = ((now_ms - timestamp_ms) / 1000).max(0);
    if diff_secs < 60 {
        return t.tr("now", "刚刚").to_owned();
    }
    let mins = diff_secs / 60;
    if mins < 60 {
        return if t.zh {
            format!("{mins} 分钟前")
        } else {
            format!("{mins}m")
        };
    }
    let hours = mins / 60;
    if hours < 24 {
        return if t.zh {
            format!("{hours} 小时前")
        } else {
            format!("{hours}h")
        };
    }
    let days = hours / 24;
    if days < 30 {
        return if t.zh {
            format!("{days} 天前")
        } else {
            format!("{days}d")
        };
    }
    let months = days / 30;
    if months < 12 {
        return if t.zh {
            format!("{months} 个月前")
        } else {
            format!("{months}mo")
        };
    }
    let years = days / 365;
    if t.zh {
        format!("{years} 年前")
    } else {
        format!("{years}y")
    }
}

fn now_millis() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp() * 1000
}

fn demo_workspace(branch: &str, oid: &str) -> RepoWorkspace {
    RepoWorkspace {
        branch: Some(branch.to_owned()),
        oid: Some(oid.to_owned()),
        detached: false,
        default_branch: Some("main".to_owned()),
        uncommitted: 0,
        branch_template: DEFAULT_BRANCH_TEMPLATE.to_owned(),
        default_workspace: ProjectWorkspaceOverride::Inherit,
        template_failed: false,
    }
}

fn demo_branches(current: &str, oid: &str) -> WorkspaceBranches {
    let now = now_millis();
    let mut names = vec![
        ("main", oid, now - 120_000, false),
        ("rust", "741938b4f1a2c3d4", now - 3_600_000, false),
        (
            "feat/composer-tray",
            "93c4f3a7e1b2c3d4",
            now - 86_400_000,
            false,
        ),
    ];
    if !names.iter().any(|(name, ..)| *name == current) {
        names.insert(0, (current, oid, now, false));
    }
    WorkspaceBranches {
        branches: names
            .into_iter()
            .map(|(name, hash, at, in_wt)| LocalBranch {
                name: name.to_owned(),
                current: name == current,
                oid: Some(hash.to_owned()),
                committed_at: Some(at),
                in_worktree: in_wt,
            })
            .collect(),
        remote_branches: vec![
            RemoteBranch {
                name: "origin/main".to_owned(),
                oid: oid.to_owned(),
                committed_at: Some(now - 120_000),
            },
            RemoteBranch {
                name: "origin/rust".to_owned(),
                oid: "741938b4f1a2c3d4".to_owned(),
                committed_at: Some(now - 3_600_000),
            },
        ],
        omitted: 0,
    }
}

pub(crate) struct State {
    pub(super) page: Page,
    pub(super) project: String,
    pub(super) status: Option<WorkspaceSnapshot>,
    status_pending: Option<u32>,
    status_failed: bool,
    status_dirty: bool,
    pub(super) branches: Option<WorkspaceBranches>,
    branches_pending: Option<u32>,
    branches_error: bool,
    switching: Option<(u32, String, bool)>,
    switch_error: Option<SwitchError>,
    template_saving: Option<(u32, String, String)>,
    template_save_error: Option<String>,
    prefix_dirty: bool,
    manual: HashMap<String, Where>,
    remembered: HashMap<String, Where>,
    base: HashMap<String, String>,
    pub(super) slug: String,
    demo_branch: HashMap<String, String>,
    demo_template: HashMap<String, String>,
    pub(super) branch_search: Entity<InputState>,
    pub(super) prefix_input: Entity<InputState>,
    pub(super) slug_input: Entity<InputState>,
    focus_search: bool,
    focus_slug: bool,
    _subscriptions: Vec<Subscription>,
}

impl State {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Workbench>) -> Self {
        let branch_search = cx.new(|cx| InputState::new(window, cx));
        let prefix_input = cx.new(|cx| InputState::new(window, cx));
        let slug_input = cx.new(|cx| InputState::new(window, cx));

        let search_sub = cx.subscribe_in(
            &branch_search,
            window,
            |this: &mut Workbench, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change if this.composer.open_menu == Some(ComposerMenu::Worktree) => {
                    cx.notify();
                }
                InputEvent::PressEnter { .. }
                    if this.composer.open_menu == Some(ComposerMenu::Worktree)
                        && !input.read(cx).is_composing() =>
                {
                    this.accept_worktree_search(window, cx);
                }
                _ => {}
            },
        );

        let prefix_sub = cx.subscribe_in(
            &prefix_input,
            window,
            |this: &mut Workbench, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change
                    if this.composer.open_menu == Some(ComposerMenu::Worktree)
                        && this.composer.worktree.page == Page::Name =>
                {
                    let text = input.read(cx).text().to_string();
                    if let Some(before_slash) = text.strip_suffix('/') {
                        let clean = before_slash.trim().to_owned();
                        input.update(cx, |state, cx| state.set_value(clean, window, cx));
                        this.composer.worktree.prefix_dirty = true;
                        this.composer.worktree.template_save_error = None;
                        this.commit_worktree_prefix(cx);
                        this.composer.worktree.slug_input.update(cx, |state, cx| {
                            state.focus(window, cx);
                            state.set_selected_range(0..0, cx);
                        });
                    } else {
                        this.composer.worktree.prefix_dirty = true;
                        this.composer.worktree.template_save_error = None;
                    }
                    cx.notify();
                }
                InputEvent::Blur if this.composer.worktree.page == Page::Name => {
                    this.commit_worktree_prefix(cx);
                    cx.notify();
                }
                InputEvent::PressEnter { .. }
                    if this.composer.open_menu == Some(ComposerMenu::Worktree)
                        && this.composer.worktree.page == Page::Name
                        && !input.read(cx).is_composing() =>
                {
                    this.confirm_worktree_name_page(window, cx);
                }
                _ => {}
            },
        );

        let slug_sub = cx.subscribe_in(
            &slug_input,
            window,
            |this: &mut Workbench, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change
                    if this.composer.open_menu == Some(ComposerMenu::Worktree)
                        && this.composer.worktree.page == Page::Name =>
                {
                    this.composer.worktree.slug =
                        input.read(cx).text().to_string().trim().to_owned();
                    cx.notify();
                }
                InputEvent::PressEnter { .. }
                    if this.composer.open_menu == Some(ComposerMenu::Worktree)
                        && this.composer.worktree.page == Page::Name
                        && !input.read(cx).is_composing() =>
                {
                    this.confirm_worktree_name_page(window, cx);
                }
                _ => {}
            },
        );

        Self {
            page: Page::Home,
            project: String::new(),
            status: None,
            status_pending: None,
            status_failed: false,
            status_dirty: false,
            branches: None,
            branches_pending: None,
            branches_error: false,
            switching: None,
            switch_error: None,
            template_saving: None,
            template_save_error: None,
            prefix_dirty: false,
            manual: HashMap::new(),
            remembered: HashMap::new(),
            base: HashMap::new(),
            slug: String::new(),
            demo_branch: HashMap::new(),
            demo_template: HashMap::new(),
            branch_search,
            prefix_input,
            slug_input,
            focus_search: false,
            focus_slug: false,
            _subscriptions: vec![search_sub, prefix_sub, slug_sub],
        }
    }

    pub(crate) fn is_composing(&self, cx: &App) -> bool {
        self.branch_search.read(cx).is_composing()
            || self.prefix_input.read(cx).is_composing()
            || self.slug_input.read(cx).is_composing()
    }

    pub(crate) fn disconnect(&mut self) {
        self.status = None;
        self.status_pending = None;
        self.status_failed = false;
        self.status_dirty = false;
        self.branches = None;
        self.branches_pending = None;
        self.branches_error = false;
        self.switching = None;
        self.switch_error = None;
        self.template_saving = None;
        self.template_save_error = None;
        self.prefix_dirty = false;
        self.page = Page::Home;
    }

    pub(crate) fn handles_token(&self, token: u32) -> bool {
        token != 0
            && (self.status_pending == Some(token)
                || self.branches_pending == Some(token)
                || self.switching.as_ref().is_some_and(|(t, ..)| *t == token)
                || self
                    .template_saving
                    .as_ref()
                    .is_some_and(|(t, ..)| *t == token))
    }

    pub(crate) fn clear_after_create(&mut self, project: &str) {
        self.manual.remove(project);
        self.slug.clear();
    }

    pub(crate) fn reset_for_open(&mut self) {
        self.page = Page::Home;
        self.switch_error = None;
        self.template_save_error = None;
        self.prefix_dirty = false;
        self.focus_search = false;
        self.focus_slug = false;
        if self.status_failed || matches!(self.status, Some(WorkspaceSnapshot::Stale)) {
            self.status_failed = false;
            self.status_dirty = true;
        }
    }

    fn bind_project(&mut self, project: &str) {
        if self.project == project {
            return;
        }
        self.project = project.to_owned();
        self.status = None;
        self.status_pending = None;
        self.status_failed = false;
        self.status_dirty = false;
        self.branches = None;
        self.branches_pending = None;
        self.branches_error = false;
        self.switching = None;
        self.switch_error = None;
        self.template_saving = None;
        self.template_save_error = None;
        self.prefix_dirty = false;
        self.page = Page::Home;
    }

    pub(crate) fn repo(&self, project: &str) -> Option<&RepoWorkspace> {
        if self.project != project {
            return None;
        }
        match self.status.as_ref()? {
            WorkspaceSnapshot::Repo(repo) => Some(repo),
            _ => None,
        }
    }

    fn repo_mut(&mut self, project: &str) -> Option<&mut RepoWorkspace> {
        if self.project != project {
            return None;
        }
        match self.status.as_mut()? {
            WorkspaceSnapshot::Repo(repo) => Some(repo),
            _ => None,
        }
    }

    pub(crate) fn effective_where(&self, project: &str, global_policy: usize) -> Where {
        let project_override = self
            .repo(project)
            .map_or(ProjectWorkspaceOverride::Inherit, |r| r.default_workspace);
        resolve_where(
            self.manual.get(project).copied(),
            project_override,
            global_policy,
            self.remembered.get(project).copied(),
        )
    }

    pub(crate) fn chosen_base<'a>(
        &'a self,
        project: &str,
        repo: &'a RepoWorkspace,
    ) -> Option<&'a str> {
        self.base
            .get(project)
            .map(String::as_str)
            .or_else(|| repo.current_base())
    }

    fn base_label<'a>(&'a self, repo: &'a RepoWorkspace, value: &'a str) -> String {
        if repo.branch.is_none() && repo.oid.as_deref() == Some(value) {
            short_oid(value).to_owned()
        } else {
            value.to_owned()
        }
    }

    fn base_oid<'a>(&'a self, repo: &'a RepoWorkspace, base: &str) -> Option<&'a str> {
        if repo.current_base() == Some(base) {
            return repo.oid.as_deref();
        }
        let list = self.branches.as_ref()?;
        list.branches
            .iter()
            .find(|b| b.name == base)
            .and_then(|b| b.oid.as_deref())
            .or_else(|| {
                list.remote_branches
                    .iter()
                    .find(|b| b.name == base)
                    .map(|b| b.oid.as_str())
            })
    }

    fn base_is_remote(&self, base: &str) -> bool {
        self.branches
            .as_ref()
            .is_some_and(|list| list.remote_branches.iter().any(|b| b.name == base))
    }

    fn base_is_commit(&self, repo: &RepoWorkspace, base: &str) -> bool {
        repo.is_detached() && repo.current_base() == Some(base)
    }

    pub(crate) fn branch_template(&self, project: &str) -> &str {
        self.repo(project)
            .map_or(DEFAULT_BRANCH_TEMPLATE, |r| r.branch_template.as_str())
    }

    pub(crate) fn current_named_branch(&self, project: &str) -> Option<String> {
        named_branch(self.branch_template(project), &self.slug)
    }

    pub(crate) fn active_branch_label(&self, project: &str) -> Option<String> {
        self.repo(project).and_then(RepoWorkspace::local_label)
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum WireWorkspace {
    Empty,
    Stale,
    #[serde(rename_all = "camelCase")]
    Repo {
        branch: Option<String>,
        oid: Option<String>,
        detached: bool,
        #[serde(default)]
        default_branch: Option<String>,
        #[serde(default)]
        uncommitted: usize,
        #[serde(default)]
        branch_template: String,
        #[serde(default)]
        default_workspace: String,
        #[serde(default)]
        template_failed: bool,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireSwitchResult {
    ok: bool,
    branch: Option<String>,
    oid: Option<String>,
    #[serde(default)]
    detached: bool,
    #[serde(default)]
    uncommitted: usize,
    kind: Option<String>,
    #[serde(default)]
    suggest_worktree: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireTemplateResult {
    branch_template: String,
}

impl Workbench {
    pub(crate) fn composer_worktree_eligible(&self, index: usize) -> bool {
        let Some(session) = self.sessions.get(index) else {
            return false;
        };
        if !session.is_draft() || session.project.is_empty() {
            return false;
        }
        let in_workflow = self
            .composer
            .drafts
            .get(self.active, index)
            .is_some_and(|s| s.launch_mode == super::LaunchMode::Workflow);
        if in_workflow {
            return false;
        }
        if self.live.is_some() {
            // Trust the authoritative git.status probe over the startup project scan,
            // which may time out before detecting repositories on large Windows trees.
            if self.composer.worktree.repo(&session.project).is_some() {
                return true;
            }
            if self.composer.worktree.project == session.project
                && matches!(
                    self.composer.worktree.status,
                    Some(WorkspaceSnapshot::Empty)
                )
            {
                return false;
            }
            self.project_is_git(&session.project)
        } else {
            self.project_is_git(&session.project)
        }
    }

    pub(crate) fn worktree_request_for_create(
        &self,
        index: usize,
    ) -> Result<Option<CreateWorktree>, &'static str> {
        if !self.composer_worktree_eligible(index) {
            return Ok(None);
        }
        let project = &self.sessions[index].project;
        let where_ = self
            .composer
            .worktree
            .effective_where(project, self.settings.new_session_workspace);
        if where_ != Where::Worktree {
            return Ok(None);
        }
        let repo = self.composer.worktree.repo(project);
        let base = repo
            .and_then(|r| self.composer.worktree.chosen_base(project, r))
            .or_else(|| self.composer.worktree.base.get(project).map(String::as_str))
            .unwrap_or("HEAD")
            .to_owned();
        let branch = if let Some(named) = self.composer.worktree.current_named_branch(project) {
            if branch_problem(&named).is_some() {
                return Err("invalid_branch_name");
            }
            Some(named)
        } else {
            None
        };
        Ok(Some(CreateWorktree { base, branch }))
    }

    pub(super) fn ensure_composer_workspace(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.sessions.get(self.active) else {
            return;
        };
        if session.project.is_empty() || (!session.is_draft() && session.worktree.is_some()) {
            return;
        }
        let project = session.project.clone();
        if self.live.is_none() && !self.project_is_git(&project) {
            return;
        }
        self.composer.worktree.bind_project(&project);

        if self.live.is_none() {
            if self.composer.worktree.status.is_none() {
                let branch = self
                    .composer
                    .worktree
                    .demo_branch
                    .get(&project)
                    .cloned()
                    .unwrap_or_else(|| "main".to_owned());
                let mut repo = demo_workspace(&branch, "1c8f28db");
                if let Some(tpl) = self.composer.worktree.demo_template.get(&project) {
                    repo.branch_template = tpl.clone();
                }
                self.composer.worktree.status = Some(WorkspaceSnapshot::Repo(repo));
                self.composer.worktree.branches = Some(demo_branches(&branch, "1c8f28db"));
            }
            return;
        }

        if !self.services_ready() {
            return;
        }
        let need_status = (self.composer.worktree.status.is_none()
            && !self.composer.worktree.status_failed)
            || self.composer.worktree.status_dirty;
        if need_status && self.composer.worktree.status_pending.is_none() {
            self.composer.worktree.status_dirty = false;
            self.request_workspace_status(&project, cx);
        }
        let need_branches = self.composer.open_menu == Some(ComposerMenu::Worktree)
            && self.composer.worktree.branches.is_none()
            && !self.composer.worktree.branches_error
            && self.composer.worktree.branches_pending.is_none();
        if need_branches {
            self.request_workspace_branches(&project, cx);
        }
    }

    fn request_workspace_status(&mut self, project: &str, cx: &mut Context<Self>) {
        if let Some(token) = self.send_service(
            "git",
            self.active,
            json!({"action": "workspace", "project": project}),
            cx,
        ) {
            self.composer.worktree.status_pending = Some(token);
            self.composer.worktree.status_failed = false;
        } else {
            self.composer.worktree.status_pending = None;
            self.composer.worktree.status_failed = true;
        }
    }

    fn request_workspace_branches(&mut self, project: &str, cx: &mut Context<Self>) {
        if let Some(token) = self.send_service(
            "git",
            self.active,
            json!({"action": "workspaceBranches", "project": project}),
            cx,
        ) {
            self.composer.worktree.branches_pending = Some(token);
            self.composer.worktree.branches_error = false;
        } else {
            self.composer.worktree.branches_pending = None;
            self.composer.worktree.branches_error = true;
        }
    }

    pub(crate) fn receive_composer_git_event(&mut self, data: &Value, cx: &mut Context<Self>) {
        if data["action"] != "workspaceChanged" {
            return;
        }
        let Some(project) = data["project"].as_str() else {
            return;
        };
        if self.composer.worktree.project == project {
            self.composer.worktree.status_dirty = true;
            self.composer.worktree.branches = None;
            self.composer.worktree.branches_error = false;
            cx.notify();
        }
    }

    pub(crate) fn receive_composer_git(
        &mut self,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let wt = &mut self.composer.worktree;
        if wt.status_pending == Some(token) {
            wt.status_pending = None;
            match result.and_then(|v| {
                serde_json::from_value::<WireWorkspace>(v).map_err(|_| "invalid_request".to_owned())
            }) {
                Ok(WireWorkspace::Empty) => {
                    wt.status = Some(WorkspaceSnapshot::Empty);
                    wt.status_failed = false;
                }
                Ok(WireWorkspace::Stale) => {
                    wt.status = Some(WorkspaceSnapshot::Stale);
                    wt.status_failed = false;
                }
                Ok(WireWorkspace::Repo {
                    branch,
                    oid,
                    detached,
                    default_branch,
                    uncommitted,
                    branch_template,
                    default_workspace,
                    template_failed,
                }) => {
                    let repo_project = wt.project.clone();
                    wt.status = Some(WorkspaceSnapshot::Repo(RepoWorkspace {
                        branch,
                        oid,
                        detached,
                        default_branch,
                        uncommitted,
                        branch_template: if branch_template.is_empty() {
                            DEFAULT_BRANCH_TEMPLATE.to_owned()
                        } else {
                            branch_template
                        },
                        default_workspace: ProjectWorkspaceOverride::from_wire(&default_workspace),
                        template_failed,
                    }));
                    wt.status_failed = false;
                    if let Some(live) = &mut self.live {
                        live.mark_project_git(&repo_project, true);
                    }
                }
                Err(_) => {
                    wt.status_failed = true;
                }
            }
            cx.notify();
            return;
        }

        if wt.branches_pending == Some(token) {
            wt.branches_pending = None;
            match result.and_then(|v| {
                serde_json::from_value::<WorkspaceBranches>(v)
                    .map_err(|_| "invalid_request".to_owned())
            }) {
                Ok(list) => {
                    wt.branches = Some(list);
                    wt.branches_error = false;
                }
                Err(_) => {
                    wt.branches_error = true;
                }
            }
            cx.notify();
            return;
        }

        if wt.switching.as_ref().is_some_and(|(t, ..)| *t == token) {
            let (_, branch, create) = wt.switching.take().unwrap();
            let t = self.theme;
            match result.and_then(|v| {
                serde_json::from_value::<WireSwitchResult>(v)
                    .map_err(|_| "request_failed".to_owned())
            }) {
                Ok(outcome) if outcome.ok => {
                    let project = self.composer.worktree.project.clone();
                    let next_branch = outcome.branch.clone().unwrap_or_else(|| branch.clone());
                    if let Some(repo) = self.composer.worktree.repo_mut(&project) {
                        repo.branch = outcome.branch;
                        repo.oid = outcome.oid;
                        repo.detached = outcome.detached;
                        repo.uncommitted = outcome.uncommitted;
                    }
                    self.composer.worktree.switch_error = None;
                    self.composer.worktree.branches = None;
                    self.composer.worktree.status_dirty = true;
                    if self.composer.open_menu == Some(ComposerMenu::Worktree) {
                        self.composer.worktree.page = Page::Home;
                    }
                    let msg = if create {
                        if t.zh {
                            format!("已新建并切换到分支 {next_branch}")
                        } else {
                            format!("Created and switched to {next_branch}")
                        }
                    } else if t.zh {
                        format!("已切换到分支 {next_branch}")
                    } else {
                        format!("Switched to {next_branch}")
                    };
                    self.notice(msg, cx);
                }
                Ok(outcome) => {
                    let kind = outcome
                        .kind
                        .as_deref()
                        .map_or(SwitchFailureKind::Failed, SwitchFailureKind::from_wire);
                    let err = SwitchError {
                        branch: branch.clone(),
                        create,
                        kind,
                        suggest_worktree: outcome.suggest_worktree,
                    };
                    if self.composer.open_menu == Some(ComposerMenu::Worktree)
                        && self.composer.worktree.page == Page::LocalBranch
                    {
                        self.composer.worktree.switch_error = Some(err);
                    } else {
                        self.notice(kind.message(&branch, create, t), cx);
                    }
                }
                Err(_) => {
                    let err = SwitchError {
                        branch: branch.clone(),
                        create,
                        kind: SwitchFailureKind::Failed,
                        suggest_worktree: false,
                    };
                    if self.composer.open_menu == Some(ComposerMenu::Worktree)
                        && self.composer.worktree.page == Page::LocalBranch
                    {
                        self.composer.worktree.switch_error = Some(err);
                    } else {
                        self.notice(SwitchFailureKind::Failed.message(&branch, create, t), cx);
                    }
                }
            }
            cx.notify();
            return;
        }

        if wt
            .template_saving
            .as_ref()
            .is_some_and(|(t, ..)| *t == token)
        {
            let (_, project, previous) = wt.template_saving.take().unwrap();
            let t = self.theme;
            match result.and_then(|v| {
                serde_json::from_value::<WireTemplateResult>(v)
                    .map_err(|_| "request_failed".to_owned())
            }) {
                Ok(saved) => {
                    if let Some(repo) = self.composer.worktree.repo_mut(&project) {
                        repo.branch_template = saved.branch_template;
                        repo.template_failed = false;
                    }
                    self.composer.worktree.template_save_error = None;
                }
                Err(_) => {
                    if let Some(repo) = self.composer.worktree.repo_mut(&project) {
                        repo.branch_template = previous.clone();
                    }
                    let msg = t
                        .tr("Couldn't save the branch prefix.", "没能保存分支前缀。")
                        .to_owned();
                    if self.composer.open_menu == Some(ComposerMenu::Worktree)
                        && self.composer.worktree.page == Page::Name
                    {
                        self.composer.worktree.template_save_error = Some(msg);
                        let parts = split_branch_template_prefix(&previous);
                        self.composer.worktree.prefix_input.update(cx, |s, cx| {
                            s.set_value(parts.prefix, window, cx);
                        });
                    } else {
                        self.notice(msg, cx);
                    }
                }
            }
            cx.notify();
        }
    }

    fn running_local_sessions_count(&self, project: &str) -> usize {
        self.sessions
            .iter()
            .filter(|s| {
                !s.archived
                    && !s.is_draft()
                    && s.project == project
                    && s.worktree.is_none()
                    && (s.running
                        || s.waiting
                        || matches!(
                            s.host_info.status,
                            Some(LiveStatus::Running | LiveStatus::AwaitingPermission)
                        ))
            })
            .count()
    }

    pub(super) fn worktree_go(&mut self, next: Page, window: &mut Window, cx: &mut Context<Self>) {
        if self.composer.worktree.page == Page::Name && next != Page::Name {
            self.commit_worktree_prefix(cx);
        }
        self.composer.worktree.page = next;
        match next {
            Page::Home => {
                self.composer.worktree.switch_error = None;
                self.composer.worktree.template_save_error = None;
            }
            Page::LocalBranch | Page::Base => {
                self.composer.worktree.switch_error = None;
                self.composer.worktree.focus_search = true;
                let placeholder = if next == Page::LocalBranch {
                    self.theme.tr("Find or create a branch", "查找或新建分支")
                } else {
                    self.theme.tr("Find a branch", "查找分支")
                };
                self.composer.worktree.branch_search.update(cx, |s, cx| {
                    s.set_placeholder(placeholder, window, cx);
                    if s.text().len() > 0 {
                        s.set_value("", window, cx);
                    }
                });
                let project = self.composer.worktree.project.clone();
                if self.live.is_some()
                    && !project.is_empty()
                    && self.composer.worktree.branches.is_none()
                    && self.composer.worktree.branches_pending.is_none()
                {
                    self.request_workspace_branches(&project, cx);
                }
            }
            Page::Name => {
                self.composer.worktree.template_save_error = None;
                self.composer.worktree.prefix_dirty = false;
                self.composer.worktree.focus_slug = true;
                let project = self.composer.worktree.project.clone();
                let template = self.composer.worktree.branch_template(&project).to_owned();
                let parts = split_branch_template_prefix(&template);
                let slug = self.composer.worktree.slug.clone();
                let prefix_placeholder = self.theme.tr("prefix", "前缀");
                let slug_placeholder = self.theme.tr("named for you", "由 Kettu 起名");
                self.composer.worktree.prefix_input.update(cx, |s, cx| {
                    s.set_placeholder(prefix_placeholder, window, cx);
                    s.set_value(parts.prefix, window, cx);
                });
                self.composer.worktree.slug_input.update(cx, |s, cx| {
                    s.set_placeholder(slug_placeholder, window, cx);
                    s.set_value(slug, window, cx);
                });
            }
        }
        cx.notify();
    }

    pub(crate) fn prepare_worktree_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.composer.worktree.focus_search {
            self.composer.worktree.focus_search = false;
            self.composer
                .worktree
                .branch_search
                .update(cx, |s, cx| s.focus(window, cx));
        }
        if self.composer.worktree.focus_slug {
            self.composer.worktree.focus_slug = false;
            self.composer.worktree.slug_input.update(cx, |s, cx| {
                s.focus(window, cx);
                let end = s.text().len();
                s.set_selected_range(end..end, cx);
            });
        }
    }

    pub(crate) fn consume_worktree_escape(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.composer.open_menu != Some(ComposerMenu::Worktree) {
            return false;
        }
        if self.composer.worktree.is_composing(cx) {
            return true;
        }
        if self.composer.worktree.page != Page::Home {
            if self.composer.worktree.page == Page::Name && self.composer.worktree.prefix_dirty {
                self.composer.worktree.prefix_dirty = false;
                self.composer.worktree.template_save_error = None;
                let project = self.composer.worktree.project.clone();
                let template = self.composer.worktree.branch_template(&project).to_owned();
                let parts = split_branch_template_prefix(&template);
                self.composer.worktree.prefix_input.update(cx, |s, cx| {
                    s.set_value(parts.prefix, window, cx);
                });
                cx.notify();
                return true;
            }
            self.worktree_go(Page::Home, window, cx);
            return true;
        }
        self.composer.open_menu = None;
        self.composer.focus(window, cx);
        cx.notify();
        true
    }

    fn set_worktree_where(&mut self, project: &str, next: Where, cx: &mut Context<Self>) {
        let project_override = self
            .composer
            .worktree
            .repo(project)
            .map_or(ProjectWorkspaceOverride::Inherit, |r| r.default_workspace);
        self.composer.worktree.switch_error = None;
        self.composer
            .worktree
            .manual
            .insert(project.to_owned(), next);
        if should_remember_choice(project_override, self.settings.new_session_workspace) {
            self.composer
                .worktree
                .remembered
                .insert(project.to_owned(), next);
        }
        cx.notify();
    }

    fn switch_local_branch(
        &mut self,
        branch: String,
        create: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.composer.worktree.switching.is_some() {
            return;
        }
        let project = self.composer.worktree.project.clone();
        if project.is_empty() || branch_problem(&branch).is_some() {
            return;
        }
        self.composer.worktree.switch_error = None;

        if self.live.is_none() {
            self.composer
                .worktree
                .demo_branch
                .insert(project.clone(), branch.clone());
            if let Some(repo) = self.composer.worktree.repo_mut(&project) {
                repo.branch = Some(branch.clone());
                repo.detached = false;
            }
            self.composer.worktree.branches = Some(demo_branches(&branch, "1c8f28db"));
            self.worktree_go(Page::Home, window, cx);
            let t = self.theme;
            let msg = if create {
                if t.zh {
                    format!("已新建并切换到分支 {branch}")
                } else {
                    format!("Created and switched to {branch}")
                }
            } else if t.zh {
                format!("已切换到分支 {branch}")
            } else {
                format!("Switched to {branch}")
            };
            self.notice(msg, cx);
            return;
        }

        if let Some(token) = self.send_service(
            "git",
            self.active,
            json!({
                "action": "workspaceSwitch",
                "project": project,
                "branch": branch,
                "create": create,
            }),
            cx,
        ) {
            self.composer.worktree.switching = Some((token, branch, create));
            cx.notify();
        } else {
            self.composer.worktree.switch_error = Some(SwitchError {
                branch,
                create,
                kind: SwitchFailureKind::Failed,
                suggest_worktree: false,
            });
            cx.notify();
        }
    }

    fn accept_worktree_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self
            .composer
            .worktree
            .branch_search
            .read(cx)
            .text()
            .to_string()
            .trim()
            .to_owned();
        let project = self.composer.worktree.project.clone();
        let Some(repo) = self.composer.worktree.repo(&project).cloned() else {
            return;
        };
        let Some(list) = self.composer.worktree.branches.clone() else {
            return;
        };
        match self.composer.worktree.page {
            Page::LocalBranch => {
                let matches = filtered_local_branches(&list, &repo, &query);
                if let Some(first) = matches.iter().find(|b| !b.in_worktree) {
                    if !first.current {
                        self.switch_local_branch(first.name.clone(), false, window, cx);
                    } else {
                        self.worktree_go(Page::Home, window, cx);
                    }
                    return;
                }
                if !query.is_empty()
                    && !list.branches.iter().any(|b| b.name == query)
                    && branch_problem(&query).is_none()
                {
                    self.switch_local_branch(query, true, window, cx);
                }
            }
            Page::Base => {
                let current = repo.current_base().map(str::to_owned);
                let picked = self.composer.worktree.base.get(&project).cloned();
                let (local, remote) =
                    filtered_base_branches(&list, current.as_deref(), picked.as_deref(), &query);
                if let Some(first) = local.into_iter().chain(remote).next() {
                    self.choose_worktree_base(&project, first, current.as_deref(), window, cx);
                }
            }
            _ => {}
        }
    }

    fn choose_worktree_base(
        &mut self,
        project: &str,
        value: String,
        current: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if current == Some(value.as_str()) {
            self.composer.worktree.base.remove(project);
        } else {
            self.composer
                .worktree
                .base
                .insert(project.to_owned(), value);
        }
        self.worktree_go(Page::Home, window, cx);
    }

    pub(super) fn commit_worktree_prefix(&mut self, cx: &mut Context<Self>) {
        if !self.composer.worktree.prefix_dirty {
            return;
        }
        let project = self.composer.worktree.project.clone();
        let prev_template = self.composer.worktree.branch_template(&project).to_owned();
        let parts = split_branch_template_prefix(&prev_template);
        if !parts.editable {
            self.composer.worktree.prefix_dirty = false;
            return;
        }
        let draft = self
            .composer
            .worktree
            .prefix_input
            .read(cx)
            .text()
            .to_string()
            .trim()
            .to_owned();
        if draft == parts.prefix {
            self.composer.worktree.prefix_dirty = false;
            return;
        }
        let next_template = apply_branch_template_prefix(&prev_template, &draft);
        if branch_template_problem(&next_template).is_some() {
            return;
        }
        self.composer.worktree.prefix_dirty = false;
        self.composer.worktree.template_save_error = None;
        if let Some(repo) = self.composer.worktree.repo_mut(&project) {
            repo.branch_template = next_template.clone();
        }
        if self.live.is_none() {
            self.composer
                .worktree
                .demo_template
                .insert(project, next_template);
            return;
        }
        if let Some(token) = self.send_service(
            "git",
            self.active,
            json!({
                "action": "workspaceTemplate",
                "project": project,
                "branchTemplate": next_template,
            }),
            cx,
        ) {
            self.composer.worktree.template_saving = Some((token, project, prev_template));
        }
    }

    fn confirm_worktree_name_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let project = self.composer.worktree.project.clone();
        let base_template = self.composer.worktree.branch_template(&project).to_owned();
        let parts = split_branch_template_prefix(&base_template);
        let prefix_draft = self
            .composer
            .worktree
            .prefix_input
            .read(cx)
            .text()
            .to_string()
            .trim()
            .to_owned();
        let effective_template = if parts.editable && self.composer.worktree.prefix_dirty {
            apply_branch_template_prefix(&base_template, &prefix_draft)
        } else {
            base_template
        };
        if parts.editable
            && self.composer.worktree.prefix_dirty
            && branch_template_problem(&effective_template).is_some()
        {
            return;
        }
        if let Some(branch) = named_branch(&effective_template, &self.composer.worktree.slug)
            && branch_problem(&branch).is_some()
        {
            return;
        }
        self.commit_worktree_prefix(cx);
        self.worktree_go(Page::Home, window, cx);
    }

    pub(super) fn render_worktree_tray_chip(
        &self,
        index: usize,
        focused: bool,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if !self.composer_worktree_eligible(index) {
            return None;
        }
        let t = self.theme;
        let project = self.sessions[index].project.as_str();
        let repo = self.composer.worktree.repo(project);
        let where_ = self
            .composer
            .worktree
            .effective_where(project, self.settings.new_session_workspace);
        let is_worktree = where_ == Where::Worktree;
        let open = focused && self.composer.open_menu == Some(ComposerMenu::Worktree);
        let wash = t.c("composer-hover-fill").opacity(0.65);
        let mono = self.settings.code_family();

        let icon_name = if is_worktree {
            "GitForkIcon"
        } else if repo.is_some_and(RepoWorkspace::is_detached) {
            "GitCommitIcon"
        } else {
            "GitBranchIcon"
        };

        let trigger_label: gpui::AnyElement = if is_worktree {
            let base = repo
                .and_then(|r| {
                    self.composer
                        .worktree
                        .chosen_base(project, r)
                        .map(|b| self.composer.worktree.base_label(r, b))
                })
                .unwrap_or_else(|| "HEAD".to_owned());
            row()
                .min_w_0()
                .gap(px(4.))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(t.c(if open {
                            "text-primary"
                        } else {
                            "composer-muted"
                        }))
                        .child(if t.zh { "工作树 ·" } else { "Worktree ·" }),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_family(mono)
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(t.c(if open {
                            "text-primary"
                        } else {
                            "composer-muted"
                        }))
                        .child(base),
                )
                .into_any_element()
        } else if let Some(branch) = repo.and_then(RepoWorkspace::local_label) {
            div()
                .min_w_0()
                .truncate()
                .font_family(mono)
                .text_size(px(12.))
                .line_height(px(16.))
                .text_color(t.c(if open {
                    "text-primary"
                } else {
                    "composer-muted"
                }))
                .child(branch)
                .into_any_element()
        } else {
            div()
                .min_w_0()
                .truncate()
                .text_size(px(12.))
                .line_height(px(16.))
                .text_color(t.c(if open {
                    "text-primary"
                } else {
                    "composer-muted"
                }))
                .child(t.tr("Local", "本地"))
                .into_any_element()
        };

        Some(
            div()
                .relative()
                .min_w_0()
                .child(
                    row()
                        .id("composer-tray-worktree")
                        .h(px(26.))
                        .px(px(8.))
                        .gap(px(6.))
                        .max_w(px(210.))
                        .min_w_0()
                        .rounded_full()
                        .cursor_pointer()
                        .role(gpui::Role::Button)
                        .aria_label(t.tr("Where the session works", "会话在哪里工作"))
                        .when(open, |d| d.bg(wash))
                        .hover(move |s| s.bg(wash))
                        .when(focused, |d| {
                            d.on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.toggle_composer_menu(
                                        ComposerMenu::Worktree,
                                        ev.position,
                                        cx,
                                    );
                                }),
                            )
                        })
                        .child(icon(
                            icon_name,
                            13.5,
                            t.c(if open {
                                "text-primary"
                            } else {
                                "composer-muted"
                            }),
                        ))
                        .child(trigger_label),
                )
                .when(open, |d| {
                    d.child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .child(self.render_worktree_popover(width, cx)),
                    )
                }),
        )
    }

    pub(super) fn render_active_worktree_tag(&self, wt: &SessionWorktree) -> Div {
        let t = self.theme;
        let mono = self.settings.code_family();
        let folder = wt
            .cwd
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(wt.path.as_str());
        let label = if wt.branch.trim().is_empty() {
            t.tr("Worktree unavailable", "工作树不可用")
        } else {
            wt.branch.as_str()
        };
        let tip = if wt.is_unreadable() {
            t.tr("Worktree metadata is unreadable", "工作树元数据不可读")
                .to_owned()
        } else if t.zh {
            format!("在分支 {} 的工作树里工作\n{}", wt.branch, folder)
        } else {
            format!("Works in a worktree on {}\n{}", wt.branch, folder)
        };
        div().min_w_0().child(
            row()
                .id("composer-tray-worktree-active")
                .h(px(26.))
                .px(px(7.))
                .gap(px(5.))
                .max_w(px(200.))
                .min_w_0()
                .rounded_full()
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .child(icon("GitForkIcon", 13.5, t.c("composer-muted")))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_family(mono)
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(t.c("composer-muted"))
                        .child(label.to_owned()),
                ),
        )
    }

    pub(super) fn render_worktree_note(&self, index: usize) -> Option<Div> {
        if !self.composer_worktree_eligible(index) {
            return None;
        }
        let project = self.sessions[index].project.as_str();
        let where_ = self
            .composer
            .worktree
            .effective_where(project, self.settings.new_session_workspace);
        if where_ != Where::Worktree {
            return None;
        }
        let repo = self.composer.worktree.repo(project)?;
        let base = self.composer.worktree.chosen_base(project, repo)?;
        let t = self.theme;
        let mono = self.settings.code_family();
        let base_display = self.composer.worktree.base_label(repo, base);
        let detached = self.composer.worktree.base_is_commit(repo, base);
        let oid = if !detached && repo.current_base() == Some(base) {
            repo.oid.as_deref().map(short_oid)
        } else {
            None
        };
        let named = self
            .composer
            .worktree
            .current_named_branch(project)
            .filter(|b| branch_problem(b).is_none());

        let base_el = if detached {
            div()
                .font_family(mono)
                .text_size(px(11.5))
                .text_color(t.c("text-primary"))
                .child(base_display)
        } else {
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-primary"))
                .child(base_display)
        };

        let mut line = row()
            .w_full()
            .h(px(22.))
            .mt(px(4.))
            .px(px(11.))
            .gap(px(6.))
            .min_w_0()
            .text_size(px(12.))
            .text_color(t.c("text-secondary"))
            .child(icon("GitForkIcon", 12., t.c("text-tertiary")));

        let mut text = row().min_w_0().flex_1().gap(px(4.)).overflow_hidden();
        if t.zh {
            text = text.child("从").child(base_el);
            if let Some(short) = oid {
                text = text.child("的").child(
                    div()
                        .font_family(mono)
                        .text_size(px(11.5))
                        .text_color(t.c("text-secondary"))
                        .child(short.to_owned()),
                );
            }
            if let Some(branch) = named {
                text = text.child("切出新分支").child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_family(mono)
                        .text_size(px(11.5))
                        .text_color(t.c("text-primary"))
                        .child(branch),
                );
            } else {
                text = text.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child("切出新分支，发出时由 Kettu 起名。"),
                );
            }
        } else if let Some(branch) = named {
            text = text
                .child("Starts on")
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_family(mono)
                        .text_size(px(11.5))
                        .text_color(t.c("text-primary"))
                        .child(branch),
                )
                .child(", cut from")
                .child(base_el);
            if let Some(short) = oid {
                text = text.child("at").child(
                    div()
                        .font_family(mono)
                        .text_size(px(11.5))
                        .child(short.to_owned()),
                );
            }
        } else {
            text = text
                .child("Starts on a new branch, cut from")
                .child(base_el);
            if let Some(short) = oid {
                text = text.child("at").child(
                    div()
                        .font_family(mono)
                        .text_size(px(11.5))
                        .child(short.to_owned()),
                );
            }
            text = text.child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(". Kettu names it when you send."),
            );
        }

        line = line.child(text);
        Some(line)
    }

    fn render_worktree_popover(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let pop_w = (width - 16.).clamp(260., 340.);
        let project = self
            .sessions
            .get(self.active)
            .map_or("", |s| s.project.as_str());
        let repo = self.composer.worktree.repo(project);

        let panel = col().p(px(6.)).child(match self.composer.worktree.page {
            Page::Home => self.render_worktree_home(project, repo, cx),
            Page::LocalBranch => self.render_worktree_local_branch(project, repo, cx),
            Page::Base => self.render_worktree_base(project, repo, cx),
            Page::Name => self.render_worktree_name(project, cx),
        });

        self.render_popup_surface(
            ComposerMenu::Worktree,
            "composer-menu-worktree",
            Anchor::BottomLeft,
            pop_w,
            panel,
            cx,
        )
    }

    fn render_worktree_home(
        &self,
        project: &str,
        repo: Option<&RepoWorkspace>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mono = self.settings.code_family();
        let where_ = self
            .composer
            .worktree
            .effective_where(project, self.settings.new_session_workspace);
        let local_label = repo
            .and_then(RepoWorkspace::local_label)
            .unwrap_or_else(|| t.tr("Local", "本地").to_owned());
        let local_icon = if repo.is_some_and(RepoWorkspace::is_detached) {
            "GitCommitIcon"
        } else {
            "GitBranchIcon"
        };
        let switching = self.composer.worktree.switching.is_some();
        let project_local = project.to_owned();
        let project_wt = project.to_owned();

        let thumb_border = t
            .c("composer-border")
            .opacity(if t.dark { 0.85 } else { 0.65 });
        let seg_track = row()
            .w_full()
            .h(px(32.))
            .p(px(2.))
            .gap(px(2.))
            .rounded(px(8.))
            .bg(t.c("segment-track"))
            .shadow(inset_ring(t.c("segment-track-border").opacity(if t.dark {
                0.85
            } else {
                0.65
            })))
            .child(
                row()
                    .id("worktree-seg-local")
                    .flex_1()
                    .h_full()
                    .min_w_0()
                    .px(px(8.))
                    .gap(px(6.))
                    .justify_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(where_ == Where::Local, |d| {
                        d.bg(t.c("segment-thumb"))
                            .border_1()
                            .border_color(thumb_border)
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_worktree_where(&project_local, Where::Local, cx);
                    }))
                    .child(icon(
                        local_icon,
                        14.,
                        t.c(if where_ == Where::Local {
                            "segment-text-active"
                        } else {
                            "segment-icon"
                        }),
                    ))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .font_weight(if where_ == Where::Local {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(t.c(if where_ == Where::Local {
                                "segment-text-active"
                            } else {
                                "segment-text"
                            }))
                            .child(local_label.clone()),
                    ),
            )
            .child(
                row()
                    .id("worktree-seg-new")
                    .flex_1()
                    .h_full()
                    .min_w_0()
                    .px(px(8.))
                    .gap(px(6.))
                    .justify_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(where_ == Where::Worktree, |d| {
                        d.bg(t.c("segment-thumb"))
                            .border_1()
                            .border_color(thumb_border)
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_worktree_where(&project_wt, Where::Worktree, cx);
                    }))
                    .child(icon(
                        "GitForkIcon",
                        14.,
                        t.c(if where_ == Where::Worktree {
                            "segment-text-active"
                        } else {
                            "segment-icon"
                        }),
                    ))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .font_weight(if where_ == Where::Worktree {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(t.c(if where_ == Where::Worktree {
                                "segment-text-active"
                            } else {
                                "segment-text"
                            }))
                            .child(t.tr("New worktree", "新工作树")),
                    ),
            );

        let mut body = col().w_full().child(seg_track);

        if where_ == Where::Local {
            if let Some(repo) = repo {
                let branch_display = repo
                    .local_label()
                    .unwrap_or_else(|| t.tr("Local", "本地").to_owned());
                let oid_short = repo
                    .oid
                    .as_deref()
                    .filter(|_| repo.branch.is_some())
                    .map(|oid| short_oid(oid).to_owned());

                let card = col()
                    .mt(px(6.))
                    .w_full()
                    .overflow_hidden()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        worktree_setting_row(
                            "worktree-local-branch-row",
                            t.tr("Branch", "分支"),
                            false,
                            switching,
                            t,
                            row()
                                .min_w_0()
                                .flex_1()
                                .gap(px(6.))
                                .child(icon(local_icon, 13., t.c("text-tertiary")))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .font_family(mono)
                                        .text_size(px(12.5))
                                        .text_color(t.c("text-primary"))
                                        .child(branch_display),
                                )
                                .when(switching, |d| {
                                    d.child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(11.5))
                                            .text_color(t.c("text-tertiary"))
                                            .child(t.tr("Switching…", "切换中…")),
                                    )
                                })
                                .when(!switching, |d| {
                                    d.when_some(oid_short, |d, oid| {
                                        d.child(
                                            div()
                                                .flex_shrink_0()
                                                .font_family(mono)
                                                .text_size(px(12.))
                                                .text_color(t.c("text-tertiary"))
                                                .child(oid),
                                        )
                                    })
                                }),
                        )
                        .when(!switching, |d| {
                            d.on_click(cx.listener(|this, _, window, cx| {
                                this.worktree_go(Page::LocalBranch, window, cx);
                            }))
                        }),
                    );
                body = body.child(card);

                let running_local = self.running_local_sessions_count(project);
                if running_local > 0 {
                    let warning = if t.zh {
                        format!(
                            "此文件夹有 {running_local} 个会话正在运行，切换分支会改动它们的文件。"
                        )
                    } else if running_local == 1 {
                        "1 session is running in this folder. Switching branches changes its files."
                            .to_owned()
                    } else {
                        format!(
                            "{running_local} sessions are running in this folder. Switching branches changes their files."
                        )
                    };
                    body = body.child(
                        row()
                            .items_start()
                            .gap(px(7.))
                            .px(px(6.))
                            .pt(px(8.))
                            .child(icon("Alert02Icon", 13., t.c("warning")))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .whitespace_normal()
                                    .text_size(px(12.))
                                    .line_height(px(17.))
                                    .text_color(t.c("warning"))
                                    .child(warning),
                            ),
                    );
                }
            } else if self.composer.worktree.status_pending.is_some() {
                body = body.child(
                    div()
                        .mt(px(6.))
                        .px(px(8.))
                        .py(px(10.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .text_size(px(12.))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Reading Git status…", "正在读取 Git 状态…")),
                );
            }

            body = body.child(
                div()
                    .px(px(6.))
                    .pt(px(8.))
                    .pb(px(3.))
                    .whitespace_normal()
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "Other sessions in this project edit the same files. Pick New worktree to give this one a branch and a folder of its own.",
                        "这个项目的别的会话改的是同一批文件。选新工作树，这个会话就有自己的分支和文件夹。",
                    )),
            );
        } else {
            let template = self.composer.worktree.branch_template(project);
            let (before, after) = slug_frame(template);
            let slug = self.composer.worktree.slug.as_str();
            let named = self.composer.worktree.current_named_branch(project);
            let invalid = named
                .as_deref()
                .is_some_and(|name| branch_problem(name).is_some());

            let mut card = col()
                .mt(px(6.))
                .w_full()
                .overflow_hidden()
                .rounded(px(8.))
                .border_1()
                .border_color(t.c("border-subtle"));

            if let Some(repo) = repo {
                let base_ref = self
                    .composer
                    .worktree
                    .chosen_base(project, repo)
                    .unwrap_or("HEAD");
                let base_display = self.composer.worktree.base_label(repo, base_ref);
                let is_commit = self.composer.worktree.base_is_commit(repo, base_ref);
                let is_remote = self.composer.worktree.base_is_remote(base_ref);
                let base_icon = if is_remote {
                    "CloudIcon"
                } else if is_commit {
                    "GitCommitIcon"
                } else {
                    "GitBranchIcon"
                };
                let base_oid_short = if is_commit {
                    None
                } else {
                    self.composer
                        .worktree
                        .base_oid(repo, base_ref)
                        .map(|oid| short_oid(oid).to_owned())
                };

                card = card.child(
                    worktree_setting_row(
                        "worktree-base-row",
                        t.tr("Based on", "基于"),
                        false,
                        false,
                        t,
                        row()
                            .min_w_0()
                            .flex_1()
                            .gap(px(6.))
                            .child(icon(base_icon, 13., t.c("text-tertiary")))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(mono)
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-primary"))
                                    .child(base_display),
                            )
                            .when_some(base_oid_short, |d, oid| {
                                d.child(
                                    div()
                                        .flex_shrink_0()
                                        .font_family(mono)
                                        .text_size(px(12.))
                                        .text_color(t.c("text-tertiary"))
                                        .child(oid),
                                )
                            }),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.worktree_go(Page::Base, window, cx);
                    })),
                );
            }

            let name_content = if !slug.is_empty() {
                row()
                    .min_w_0()
                    .flex_1()
                    .overflow_hidden()
                    .font_family(mono)
                    .text_size(px(12.5))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(t.c(if invalid { "danger" } else { "text-tertiary" }))
                            .child(before),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(t.c(if invalid { "danger" } else { "text-primary" }))
                            .child(slug.to_owned()),
                    )
                    .when(!after.is_empty(), |d| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .text_color(t.c(if invalid { "danger" } else { "text-tertiary" }))
                                .child(after),
                        )
                    })
            } else {
                let template_preview = if !before.is_empty() || !after.is_empty() {
                    Some(format!("{before}…{after}"))
                } else {
                    None
                };
                row()
                    .min_w_0()
                    .flex_1()
                    .gap(px(6.))
                    .child(
                        row()
                            .flex_shrink_0()
                            .gap(px(4.))
                            .child(icon("SparklesIcon", 12., t.c("control-on")))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Auto", "自动")),
                            ),
                    )
                    .child(if let Some(preview) = template_preview {
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(mono)
                            .text_size(px(12.))
                            .text_color(t.c("text-tertiary"))
                            .child(preview)
                    } else {
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("named from your message", "按你的消息起名"))
                    })
            };

            card = card.child(
                worktree_setting_row(
                    "worktree-name-row",
                    t.tr("Branch", "分支"),
                    repo.is_some(),
                    false,
                    t,
                    name_content,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.worktree_go(Page::Name, window, cx);
                })),
            );

            body = body.child(card);

            if let Some(repo) = repo
                && repo.uncommitted > 0
            {
                let count = repo.uncommitted;
                let msg = if t.zh {
                    format!("{count} 个未提交的改动留在项目文件夹里。")
                } else if count == 1 {
                    "1 uncommitted change stays in the project folder.".to_owned()
                } else {
                    format!("{count} uncommitted changes stay in the project folder.")
                };
                body = body.child(
                    row()
                        .items_start()
                        .gap(px(7.))
                        .px(px(6.))
                        .pt(px(8.))
                        .pb(px(3.))
                        .child(icon("Alert02Icon", 13., t.c("warning")))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .whitespace_normal()
                                .text_size(px(12.))
                                .line_height(px(17.))
                                .text_color(t.c("warning"))
                                .child(msg),
                        ),
                );
            }
        }

        body
    }

    fn render_worktree_local_branch(
        &self,
        project: &str,
        repo: Option<&RepoWorkspace>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mono = self.settings.code_family();
        let mut page = col().w_full().child(worktree_page_header(
            t.tr("Switch branch", "切换分支"),
            t,
            cx,
        ));

        let running_local = self.running_local_sessions_count(project);
        if running_local > 0 {
            let warning = if t.zh {
                format!("此文件夹有 {running_local} 个会话正在运行，切换分支会改动它们的文件。")
            } else if running_local == 1 {
                "1 session is running in this folder. Switching branches changes its files."
                    .to_owned()
            } else {
                format!(
                    "{running_local} sessions are running in this folder. Switching branches changes their files."
                )
            };
            page = page.child(
                row()
                    .mb(px(6.))
                    .items_start()
                    .gap(px(7.))
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(8.))
                    .bg(t.c("warning-tint"))
                    .child(icon("Alert02Icon", 13., t.c("warning")))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .whitespace_normal()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(t.c("warning"))
                            .child(warning),
                    ),
            );
        }

        if let Some(err) = &self.composer.worktree.switch_error {
            let failed_branch = err.branch.clone();
            let was_create = err.create;
            let project_owned = project.to_owned();
            let current_branch = repo.and_then(|r| r.current_base()).map(str::to_owned);
            let mut alert = col()
                .mb(px(6.))
                .gap(px(6.))
                .px(px(9.))
                .py(px(8.))
                .rounded(px(8.))
                .border_1()
                .border_color(t.c("danger").opacity(0.35))
                .bg(t.c("danger").opacity(0.08))
                .child(
                    div()
                        .whitespace_normal()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(t.c("danger"))
                        .child(err.kind.message(&err.branch, err.create, t)),
                );
            if err.suggest_worktree {
                alert = alert
                    .child(
                        div()
                            .whitespace_normal()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr(
                                "Commit or stash your changes first, or start in a new worktree instead.",
                                "请先提交或暂存更改，或改用新工作树。",
                            )),
                    )
                    .child(
                        row().pt(px(2.)).child(
                            div()
                                .id("worktree-use-new-after-error")
                                .px(px(8.))
                                .py(px(4.))
                                .rounded(px(6.))
                                .border_1()
                                .border_color(t.c("border-default"))
                                .bg(t.c("bg-surface"))
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-primary"))
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if !was_create {
                                        if current_branch.as_deref() == Some(failed_branch.as_str())
                                        {
                                            this.composer.worktree.base.remove(&project_owned);
                                        } else {
                                            this.composer
                                                .worktree
                                                .base
                                                .insert(project_owned.clone(), failed_branch.clone());
                                        }
                                    }
                                    this.set_worktree_where(&project_owned, Where::Worktree, cx);
                                    this.worktree_go(Page::Home, window, cx);
                                }))
                                .child(t.tr("Use new worktree", "改用新工作树")),
                        ),
                    );
            }
            page = page.child(alert);
        }

        if self.composer.worktree.branches_error {
            return page.child(self.render_worktree_branches_error(project, cx));
        }
        let (Some(repo), Some(list)) = (repo, self.composer.worktree.branches.as_ref()) else {
            return page.child(worktree_loading(t));
        };

        let query = self
            .composer
            .worktree
            .branch_search
            .read(cx)
            .text()
            .to_string()
            .trim()
            .to_owned();
        let branches = filtered_local_branches(list, repo, &query);
        let create_name = (!query.is_empty()
            && !list.branches.iter().any(|b| b.name == query)
            && branch_problem(&query).is_none())
        .then_some(query.clone());
        let busy = self.composer.worktree.switching.is_some();
        let switching_name = self
            .composer
            .worktree
            .switching
            .as_ref()
            .map(|(_, b, _)| b.as_str());
        let now = now_millis();

        page = page.child(self.render_worktree_search_input(t));

        let mut rows = col()
            .id("worktree-local-branch-list")
            .w_full()
            .max_h(px(260.))
            .overflow_y_scroll()
            .gap(px(2.));

        if branches.is_empty() && create_name.is_none() {
            rows = rows.child(
                div()
                    .w_full()
                    .py(px(16.))
                    .px(px(8.))
                    .text_center()
                    .text_size(px(12.5))
                    .text_color(t.c("text-tertiary"))
                    .child(if t.zh {
                        format!("没有匹配“{query}”的分支")
                    } else {
                        format!("No branch matches “{query}”")
                    }),
            );
        } else {
            if !branches.is_empty() {
                rows = rows.child(branch_group_label(t.tr("Local", "本地"), t));
                for (ix, branch) in branches.into_iter().enumerate() {
                    let occupied = branch.in_worktree;
                    let is_current = branch.current;
                    let is_switching = switching_name == Some(branch.name.as_str());
                    let name = branch.name.clone();
                    let disabled = occupied || busy;
                    let item = row()
                        .id(("worktree-local-branch", ix))
                        .h(px(30.))
                        .flex_shrink_0()
                        .px(px(8.))
                        .gap(px(8.))
                        .rounded(px(6.))
                        .when(disabled, |d| d.opacity(0.6))
                        .when(!disabled, |d| {
                            d.cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if is_current {
                                        this.worktree_go(Page::Home, window, cx);
                                    } else {
                                        this.switch_local_branch(name.clone(), false, window, cx);
                                    }
                                }))
                        })
                        .child(icon(
                            if occupied {
                                "FolderLinksIcon"
                            } else {
                                "GitBranchIcon"
                            },
                            14.,
                            t.c("text-tertiary"),
                        ))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_family(mono)
                                .text_size(px(12.5))
                                .text_color(t.c("text-primary"))
                                .child(branch.name.clone()),
                        )
                        .when(is_current, |d| {
                            d.child(branch_badge(t.tr("current", "当前"), "text-secondary", t))
                        })
                        .child(div().flex_1())
                        .child(if is_switching {
                            div()
                                .flex_shrink_0()
                                .text_size(px(11.5))
                                .text_color(t.c("text-tertiary"))
                                .child(t.tr("Switching…", "切换中…"))
                        } else if occupied {
                            branch_badge(t.tr("In worktree", "工作树中"), "text-tertiary", t)
                        } else if let Some(at) = branch.committed_at {
                            div()
                                .flex_shrink_0()
                                .text_size(px(11.5))
                                .text_color(t.c("text-tertiary"))
                                .child(short_ago(at, now, t))
                        } else {
                            div()
                        });
                    rows = rows.child(item);
                }
            }

            if let Some(new_name) = create_name {
                let label = if t.zh {
                    format!("新建“{new_name}”")
                } else {
                    format!("Create “{new_name}”")
                };
                rows = rows
                    .child(div().my(px(4.)).h(px(1.)).bg(t.c("border-subtle")))
                    .child(
                        row()
                            .id("worktree-create-local-branch")
                            .h(px(30.))
                            .flex_shrink_0()
                            .px(px(8.))
                            .gap(px(8.))
                            .rounded(px(6.))
                            .when(busy, |d| d.opacity(0.6))
                            .when(!busy, |d| {
                                d.cursor_pointer()
                                    .hover(|s| s.bg(t.c("bg-hover")))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.switch_local_branch(
                                            new_name.clone(),
                                            true,
                                            window,
                                            cx,
                                        );
                                    }))
                            })
                            .child(icon("Add01Icon", 14., t.c("text-tertiary")))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-primary"))
                                    .child(label),
                            ),
                    );
            }
        }

        page.child(rows)
    }

    fn render_worktree_base(
        &self,
        project: &str,
        repo: Option<&RepoWorkspace>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mono = self.settings.code_family();
        let mut page = col()
            .w_full()
            .child(worktree_page_header(t.tr("Based on", "基于"), t, cx));

        if self.composer.worktree.branches_error {
            return page.child(self.render_worktree_branches_error(project, cx));
        }
        let (Some(repo), Some(list)) = (repo, self.composer.worktree.branches.as_ref()) else {
            return page.child(worktree_loading(t));
        };

        let query = self
            .composer
            .worktree
            .branch_search
            .read(cx)
            .text()
            .to_string()
            .trim()
            .to_owned();
        let current = repo.current_base().map(str::to_owned);
        let picked = self.composer.worktree.base.get(project).cloned();
        let active_base = picked.as_deref().or(current.as_deref());
        let (local, remote) =
            filtered_base_branches(list, current.as_deref(), picked.as_deref(), &query);
        let times: HashMap<&str, Option<i64>> = list
            .branches
            .iter()
            .map(|b| (b.name.as_str(), b.committed_at))
            .chain(
                list.remote_branches
                    .iter()
                    .map(|b| (b.name.as_str(), b.committed_at)),
            )
            .collect();
        let now = now_millis();

        page = page.child(self.render_worktree_search_input(t));

        let mut rows = col()
            .id("worktree-base-branch-list")
            .w_full()
            .max_h(px(260.))
            .overflow_y_scroll()
            .gap(px(2.));

        if local.is_empty() && remote.is_empty() {
            rows = rows.child(
                div()
                    .w_full()
                    .py(px(16.))
                    .px(px(8.))
                    .text_center()
                    .text_size(px(12.5))
                    .text_color(t.c("text-tertiary"))
                    .child(if t.zh {
                        format!("没有匹配“{query}”的分支")
                    } else {
                        format!("No branch matches “{query}”")
                    }),
            );
        } else {
            if !local.is_empty() {
                rows = rows.child(branch_group_label(t.tr("Local", "本地"), t));
                for (ix, name) in local.into_iter().enumerate() {
                    let is_current = current.as_deref() == Some(name.as_str());
                    let is_selected = active_base == Some(name.as_str());
                    let is_commit = repo.is_detached() && is_current;
                    let display = self.composer.worktree.base_label(repo, &name);
                    let at = times.get(name.as_str()).copied().flatten();
                    let project_owned = project.to_owned();
                    let current_owned = current.clone();
                    let chosen = name.clone();
                    rows = rows.child(
                        row()
                            .id(("worktree-base-local", ix))
                            .h(px(30.))
                            .flex_shrink_0()
                            .px(px(8.))
                            .gap(px(8.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .when(is_selected, |d| d.bg(t.c("bg-selected")))
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.choose_worktree_base(
                                    &project_owned,
                                    chosen.clone(),
                                    current_owned.as_deref(),
                                    window,
                                    cx,
                                );
                            }))
                            .child(icon(
                                if is_commit {
                                    "GitCommitIcon"
                                } else {
                                    "GitBranchIcon"
                                },
                                14.,
                                t.c("text-tertiary"),
                            ))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(mono)
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-primary"))
                                    .child(display),
                            )
                            .when(is_current, |d| {
                                d.child(branch_badge(t.tr("current", "当前"), "text-secondary", t))
                            })
                            .child(div().flex_1())
                            .when_some(at, |d, at| {
                                d.child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(px(11.5))
                                        .text_color(t.c("text-tertiary"))
                                        .child(short_ago(at, now, t)),
                                )
                            })
                            .when(is_selected, |d| {
                                d.child(icon("Tick02Icon", 13., t.c("text-primary")))
                            }),
                    );
                }
            }
            if !remote.is_empty() {
                rows = rows.child(branch_group_label(t.tr("Remote", "远程"), t));
                for (ix, name) in remote.into_iter().enumerate() {
                    let is_selected = active_base == Some(name.as_str());
                    let at = times.get(name.as_str()).copied().flatten();
                    let project_owned = project.to_owned();
                    let current_owned = current.clone();
                    let chosen = name.clone();
                    rows = rows.child(
                        row()
                            .id(("worktree-base-remote", ix))
                            .h(px(30.))
                            .flex_shrink_0()
                            .px(px(8.))
                            .gap(px(8.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .when(is_selected, |d| d.bg(t.c("bg-selected")))
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.choose_worktree_base(
                                    &project_owned,
                                    chosen.clone(),
                                    current_owned.as_deref(),
                                    window,
                                    cx,
                                );
                            }))
                            .child(icon("CloudIcon", 14., t.c("text-tertiary")))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(mono)
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-primary"))
                                    .child(name),
                            )
                            .child(div().flex_1())
                            .when_some(at, |d, at| {
                                d.child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(px(11.5))
                                        .text_color(t.c("text-tertiary"))
                                        .child(short_ago(at, now, t)),
                                )
                            })
                            .when(is_selected, |d| {
                                d.child(icon("Tick02Icon", 13., t.c("text-primary")))
                            }),
                    );
                }
            }
        }

        page.child(rows)
    }

    fn render_worktree_name(&self, project: &str, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let mono = self.settings.code_family();
        let repo = self.composer.worktree.repo(project);
        let template_failed = repo.is_some_and(|r| r.template_failed);
        let base_template = self.composer.worktree.branch_template(project);
        let parts = split_branch_template_prefix(base_template);
        let can_edit_prefix = parts.editable && !template_failed;
        let prefix_draft = self
            .composer
            .worktree
            .prefix_input
            .read(cx)
            .text()
            .to_string()
            .trim()
            .to_owned();
        let effective_template = if can_edit_prefix && self.composer.worktree.prefix_dirty {
            apply_branch_template_prefix(base_template, &prefix_draft)
        } else {
            base_template.to_owned()
        };
        let (before, after) = slug_frame(&effective_template);
        let prefix_invalid = can_edit_prefix
            && self.composer.worktree.prefix_dirty
            && branch_template_problem(&effective_template).is_some();
        let slug = self.composer.worktree.slug.as_str();
        let branch = named_branch(&effective_template, slug);
        let slug_invalid = branch
            .as_deref()
            .is_some_and(|name| branch_problem(name).is_some());
        let invalid = prefix_invalid || slug_invalid;
        let example = format!("{before}{EXAMPLE_SLUG}{after}");

        let mut input_group = row()
            .w_full()
            .h(px(34.))
            .px(px(6.))
            .gap(px(2.))
            .rounded(px(8.))
            .border_1()
            .border_color(t.c(if invalid { "danger" } else { "border-default" }))
            .bg(t.c("bg-app"));

        if can_edit_prefix {
            let prefix_width =
                ((prefix_draft.chars().count().max(4) as f32) * 7.5 + 14.).clamp(46., 116.);
            input_group = input_group
                .child(
                    div()
                        .w(px(prefix_width))
                        .flex_shrink_0()
                        .rounded(px(4.))
                        .px(px(4.))
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .child(
                            Input::new(&self.composer.worktree.prefix_input)
                                .xsmall()
                                .appearance(false)
                                .bordered(false)
                                .w_full()
                                .font_family(mono)
                                .text_size(px(12.5))
                                .text_color(t.c(if prefix_invalid {
                                    "danger"
                                } else {
                                    "text-secondary"
                                })),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .px(px(2.))
                        .font_family(mono)
                        .text_size(px(12.5))
                        .text_color(if prefix_draft.is_empty() {
                            t.c("text-tertiary").opacity(0.45)
                        } else {
                            t.c("text-tertiary")
                        })
                        .child("/"),
                )
                .when(!parts.literal_before_slug.is_empty(), |d| {
                    d.child(
                        div()
                            .flex_shrink_0()
                            .font_family(mono)
                            .text_size(px(12.5))
                            .text_color(t.c("text-tertiary"))
                            .child(parts.literal_before_slug),
                    )
                });
        } else if !before.is_empty() {
            input_group = input_group.child(
                div()
                    .flex_shrink_0()
                    .pl(px(4.))
                    .font_family(mono)
                    .text_size(px(12.5))
                    .text_color(t.c("text-tertiary"))
                    .child(before),
            );
        }

        input_group = input_group
            .child(
                Input::new(&self.composer.worktree.slug_input)
                    .xsmall()
                    .appearance(false)
                    .bordered(false)
                    .flex_1()
                    .min_w_0()
                    .font_family(mono)
                    .text_size(px(12.5))
                    .text_color(t.c(if slug_invalid {
                        "danger"
                    } else {
                        "text-primary"
                    })),
            )
            .when(!slug.is_empty() && !after.is_empty(), |d| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .pr(px(4.))
                        .font_family(mono)
                        .text_size(px(12.5))
                        .text_color(t.c("text-tertiary"))
                        .child(after),
                )
            });

        let help = if template_failed {
            div()
                .whitespace_normal()
                .text_size(px(12.))
                .line_height(px(17.))
                .text_color(t.c("danger"))
                .child(t.tr(
                    "Couldn't read the project's branch template.",
                    "没能读到项目的分支模板。",
                ))
        } else if let Some(save_error) = &self.composer.worktree.template_save_error {
            div()
                .whitespace_normal()
                .text_size(px(12.))
                .line_height(px(17.))
                .text_color(t.c("danger"))
                .child(save_error.clone())
        } else if invalid {
            div()
                .whitespace_normal()
                .text_size(px(12.))
                .line_height(px(17.))
                .text_color(t.c("danger"))
                .child(t.tr(
                    "Git can't take this as a branch name: no spaces, no .., none of ~ ^ : ? * [ \\, and no - at the start.",
                    "Git 不接受这个分支名：不能有空格、..、~ ^ : ? * [ \\ 这些字符，也不能以 - 开头。",
                ))
        } else {
            let text = if t.zh {
                format!("可以不填。不填时 Kettu 按第一条消息起英文名，比如 {example}。")
            } else {
                format!(
                    "Optional. Leave it empty and Kettu names the branch from your first message, in English, such as {example}."
                )
            };
            div()
                .whitespace_normal()
                .text_size(px(12.))
                .line_height(px(17.))
                .text_color(t.c("text-tertiary"))
                .child(text)
        };

        col()
            .w_full()
            .child(worktree_page_header(t.tr("Branch name", "分支名"), t, cx))
            .child(
                col()
                    .w_full()
                    .gap(px(8.))
                    .px(px(2.))
                    .pt(px(2.))
                    .pb(px(4.))
                    .child(input_group)
                    .child(help),
            )
    }

    fn render_worktree_search_input(&self, t: Theme) -> Div {
        row()
            .w_full()
            .h(px(32.))
            .mb(px(4.))
            .px(px(6.))
            .gap(px(6.))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(icon("Search01Icon", 14., t.c("text-tertiary")))
            .child(
                Input::new(&self.composer.worktree.branch_search)
                    .xsmall()
                    .appearance(false)
                    .bordered(false)
                    .flex_1()
                    .min_w_0()
                    .text_size(px(12.5))
                    .text_color(t.c("text-primary")),
            )
    }

    fn render_worktree_branches_error(&self, project: &str, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let project_owned = project.to_owned();
        col()
            .w_full()
            .gap(px(8.))
            .px(px(6.))
            .py(px(6.))
            .child(
                div()
                    .whitespace_normal()
                    .text_size(px(12.))
                    .text_color(t.c("danger"))
                    .child(t.tr("Couldn't list the branches.", "没能列出分支。")),
            )
            .child(
                row().child(
                    div()
                        .id("worktree-retry-branches")
                        .px(px(10.))
                        .py(px(5.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.composer.worktree.branches = None;
                            this.composer.worktree.branches_error = false;
                            this.request_workspace_branches(&project_owned, cx);
                            cx.notify();
                        }))
                        .child(t.tr("Retry", "重试")),
                ),
            )
    }
}

fn worktree_setting_row(
    id: &'static str,
    label: &'static str,
    divided: bool,
    disabled: bool,
    t: Theme,
    content: Div,
) -> gpui::Stateful<Div> {
    row()
        .id(id)
        .w_full()
        .min_h(px(38.))
        .pl(px(11.))
        .pr(px(10.))
        .gap(px(8.))
        .when(divided, |d| {
            d.border_t_1().border_color(t.c("border-subtle"))
        })
        .when(disabled, |d| d.opacity(0.5))
        .when(!disabled, |d| {
            d.cursor_pointer().hover(|s| s.bg(t.c("bg-hover")))
        })
        .child(
            div()
                .w(px(58.))
                .flex_shrink_0()
                .truncate()
                .text_size(px(12.))
                .text_color(t.c("text-tertiary"))
                .child(label),
        )
        .child(content)
        .child(icon("ArrowRight01Icon", 13., t.c("text-tertiary")))
}

fn worktree_page_header(title: &'static str, t: Theme, cx: &mut Context<Workbench>) -> Div {
    row()
        .w_full()
        .h(px(32.))
        .mb(px(2.))
        .justify_between()
        .child(
            row()
                .id("worktree-page-back")
                .size(px(28.))
                .justify_center()
                .rounded(px(6.))
                .cursor_pointer()
                .role(gpui::Role::Button)
                .aria_label(t.tr("Back", "返回"))
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.worktree_go(Page::Home, window, cx);
                }))
                .child(icon("ArrowLeft01Icon", 15., t.c("text-secondary"))),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_center()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-primary"))
                .child(title),
        )
        .child(div().size(px(28.)))
}

fn worktree_loading(t: Theme) -> Div {
    col()
        .w_full()
        .gap(px(10.))
        .px(px(8.))
        .py(px(12.))
        .child(
            div()
                .h(px(10.))
                .w(px(176.))
                .rounded_full()
                .bg(t.c("bg-hover")),
        )
        .child(
            div()
                .h(px(10.))
                .w(px(128.))
                .rounded_full()
                .bg(t.c("bg-hover")),
        )
        .child(
            div()
                .h(px(10.))
                .w(px(208.))
                .rounded_full()
                .bg(t.c("bg-hover")),
        )
        .child(
            div()
                .h(px(10.))
                .w(px(144.))
                .rounded_full()
                .bg(t.c("bg-hover")),
        )
}

fn branch_group_label(text: &'static str, t: Theme) -> Div {
    div()
        .px(px(8.))
        .pt(px(6.))
        .pb(px(2.))
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("text-tertiary"))
        .child(text)
}

fn branch_badge(text: &'static str, color_role: &'static str, t: Theme) -> Div {
    div()
        .flex_shrink_0()
        .px(px(5.))
        .py(px(1.))
        .rounded(px(4.))
        .bg(t.c("bg-hover"))
        .text_size(px(10.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c(color_role))
        .child(text)
}

fn filtered_local_branches(
    list: &WorkspaceBranches,
    repo: &RepoWorkspace,
    query: &str,
) -> Vec<LocalBranch> {
    let needle = query.to_lowercase();
    let current_name = (!repo.detached).then_some(repo.branch.as_deref()).flatten();
    let default_name = repo.default_branch.as_deref();
    let mut ordered = Vec::with_capacity(list.branches.len());
    if let Some(curr) = current_name
        && let Some(item) = list.branches.iter().find(|b| b.name == curr)
    {
        ordered.push(item.clone());
    }
    if let Some(def) = default_name
        && Some(def) != current_name
        && let Some(item) = list.branches.iter().find(|b| b.name == def)
    {
        ordered.push(item.clone());
    }
    for branch in &list.branches {
        if ordered.iter().any(|existing| existing.name == branch.name) {
            continue;
        }
        ordered.push(branch.clone());
    }
    if needle.is_empty() {
        return ordered;
    }
    ordered
        .into_iter()
        .filter(|b| b.name.to_lowercase().contains(&needle))
        .collect()
}

fn filtered_base_branches(
    list: &WorkspaceBranches,
    current: Option<&str>,
    base: Option<&str>,
    query: &str,
) -> (Vec<String>, Vec<String>) {
    let mut known: HashSet<&str> = HashSet::new();
    for b in &list.branches {
        known.insert(b.name.as_str());
    }
    for b in &list.remote_branches {
        known.insert(b.name.as_str());
    }
    let mut local: Vec<String> = list
        .branches
        .iter()
        .map(|b| b.name.clone())
        .filter(|name| Some(name.as_str()) != current)
        .collect();
    if let Some(curr) = current {
        local.insert(0, curr.to_owned());
    }
    if let Some(picked) = base
        && Some(picked) != current
        && !known.contains(picked)
    {
        local.push(picked.to_owned());
    }
    let remote: Vec<String> = list
        .remote_branches
        .iter()
        .map(|b| b.name.clone())
        .filter(|name| !local.contains(name))
        .collect();

    let needle = query.to_lowercase();
    if needle.is_empty() {
        return (local, remote);
    }
    let matches = |name: &String| name.to_lowercase().contains(&needle);
    (
        local.into_iter().filter(matches).collect(),
        remote.into_iter().filter(matches).collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_name_validation_matches_git_rules() {
        assert_eq!(branch_problem(""), Some("empty"));
        assert_eq!(branch_problem("-flag"), Some("dash"));
        assert_eq!(branch_problem("HEAD"), Some("reserved"));
        assert_eq!(branch_problem("@"), Some("reserved"));
        assert_eq!(branch_problem("a b"), Some("special"));
        assert_eq!(branch_problem("a..b"), Some("dots"));
        assert_eq!(branch_problem("a@{0}"), Some("atBrace"));
        assert_eq!(branch_problem("/a"), Some("emptyComponent"));
        assert_eq!(branch_problem("a/"), Some("emptyComponent"));
        assert_eq!(branch_problem("a//b"), Some("emptyComponent"));
        assert_eq!(branch_problem("a."), Some("endsDot"));
        assert_eq!(branch_problem("a/.b"), Some("componentDot"));
        assert_eq!(branch_problem("a/b.lock"), Some("componentLock"));
        assert_eq!(branch_problem(&"a".repeat(101)), Some("tooLong"));
        assert_eq!(branch_problem("kettu/fix-rss-feed-dates"), None);
        assert_eq!(branch_problem("feat/v2.1_beta"), None);
    }

    #[test]
    fn branch_template_prefix_split_apply_and_validate() {
        let parts = split_branch_template_prefix("kettu/{slug}");
        assert!(parts.editable);
        assert_eq!(parts.prefix, "kettu");
        assert_eq!(parts.rest, "{slug}");
        assert_eq!(parts.literal_before_slug, "");
        assert_eq!(
            apply_branch_template_prefix("kettu/{slug}", "feat"),
            "feat/{slug}"
        );
        assert_eq!(apply_branch_template_prefix("kettu/{slug}", ""), "{slug}");
        assert_eq!(branch_template_problem("kettu/{slug}"), None);
        assert_eq!(branch_template_problem("{type}/{issue}-{slug}"), None);
        assert_eq!(
            branch_template_problem("kettu/{unknown}"),
            Some("placeholder")
        );
        assert_eq!(branch_template_problem("-bad/{slug}"), Some("dash"));
        assert_eq!(
            slug_frame("kettu/{slug}"),
            ("kettu/".to_owned(), String::new())
        );
        assert_eq!(
            named_branch("kettu/{slug}", "fix-bug"),
            Some("kettu/fix-bug".to_owned())
        );
        assert_eq!(named_branch("kettu/{slug}", "  "), None);
    }

    #[test]
    fn workspace_precedence_matches_upstream_policy() {
        assert_eq!(
            resolve_where(None, ProjectWorkspaceOverride::Inherit, 0, None),
            Where::Local
        );
        assert_eq!(
            resolve_where(None, ProjectWorkspaceOverride::Inherit, 1, None),
            Where::Worktree
        );
        assert_eq!(
            resolve_where(
                None,
                ProjectWorkspaceOverride::Inherit,
                2,
                Some(Where::Worktree)
            ),
            Where::Worktree
        );
        assert_eq!(
            resolve_where(None, ProjectWorkspaceOverride::Local, 1, None),
            Where::Local
        );
        assert_eq!(
            resolve_where(
                Some(Where::Worktree),
                ProjectWorkspaceOverride::Local,
                0,
                None
            ),
            Where::Worktree
        );
        assert!(should_remember_choice(ProjectWorkspaceOverride::Inherit, 2));
        assert!(!should_remember_choice(ProjectWorkspaceOverride::Local, 2));
        assert!(!should_remember_choice(
            ProjectWorkspaceOverride::Inherit,
            0
        ));
    }

    #[test]
    fn base_branch_ordering_puts_current_first_and_deduplicates_remote() {
        let list = WorkspaceBranches {
            branches: vec![
                LocalBranch {
                    name: "feat".into(),
                    current: false,
                    oid: Some("1111111".into()),
                    committed_at: Some(200),
                    in_worktree: false,
                },
                LocalBranch {
                    name: "main".into(),
                    current: true,
                    oid: Some("2222222".into()),
                    committed_at: Some(100),
                    in_worktree: false,
                },
            ],
            remote_branches: vec![
                RemoteBranch {
                    name: "main".into(),
                    oid: "2222222".into(),
                    committed_at: Some(100),
                },
                RemoteBranch {
                    name: "origin/main".into(),
                    oid: "2222222".into(),
                    committed_at: Some(100),
                },
            ],
            omitted: 0,
        };
        let (local, remote) = filtered_base_branches(&list, Some("main"), None, "");
        assert_eq!(local, vec!["main", "feat"]);
        assert_eq!(remote, vec!["origin/main"]);
        let (local_q, remote_q) = filtered_base_branches(&list, Some("main"), None, "origin");
        assert!(local_q.is_empty());
        assert_eq!(remote_q, vec!["origin/main"]);
    }
}
