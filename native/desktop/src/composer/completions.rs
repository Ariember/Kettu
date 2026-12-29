//! The textarea keeps focus. Painting, keyboard movement and acceptance all use
//! the same filtered rows, including when the query narrows to one or no files.
mod live;

use gpui::{
    App, Context, FontWeight, Role, ScrollHandle, SharedString, Window, div, prelude::*, px,
};

use super::{ComposerMenu, SLASH_COMMANDS, SlashSpec, Workbench, active_slash_query, mentions};
use crate::{
    bots_live::{LiveBotAvatar, avatar::render_bot_avatar},
    commands_live::{CommandKind, LiveCommand},
    market_live::contributions::model::{
        ContributionError, ContributionMentionItem, contribution_error_label,
        contribution_icon_name,
    },
    ui::{col, icon, row, scrollbar},
};
use live::Feedback;
use std::collections::BTreeSet;
use std::sync::Arc;

pub(super) struct MentionTarget {
    session: usize,
    project: String,
    workspace_root: String,
    workspace: usize,
    access_fingerprint: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MentionBrowse {
    session: usize,
    scope_key: String,
    start: usize,
    folder: String,
}

#[derive(Clone, Copy)]
pub(super) enum Accept<'a> {
    Enter,
    Tab,
    Click(usize, &'a str),
}

#[derive(Default)]
pub(super) struct Highlight {
    index: usize,
    scroll: ScrollHandle,
    revision: u64,
}

impl Highlight {
    pub(super) fn reset(&mut self) {
        self.index = 0;
        self.revision = self.revision.wrapping_add(1);
        self.scroll.scroll_to_top_of_item(0);
    }

    pub(super) fn select(&mut self, index: usize) {
        self.index = index;
        self.revision = self.revision.wrapping_add(1);
        self.scroll.scroll_to_item(index);
    }

    fn step(&mut self, count: usize, down: bool) -> bool {
        if count == 0 {
            return false;
        }
        let index = if self.index < count { self.index } else { 0 };
        self.index = if down {
            (index + 1) % count
        } else if index == 0 {
            count - 1
        } else {
            index - 1
        };
        self.scroll.scroll_to_item(self.index);
        true
    }
}

enum Choice {
    Slash(&'static SlashSpec),
    LiveSlash(LiveCommand),
    Computer {
        computer: super::host_mentions::Computer,
        group_first: bool,
    },
    BrowseComputers {
        count: usize,
    },
    Bot {
        id: String,
        name: String,
        handle: String,
        avatar: LiveBotAvatar,
        raster: Option<Arc<gpui::Image>>,
        paused: bool,
        group_first: bool,
    },
    File {
        path: SharedString,
        scope: SharedString,
        folder: bool,
        accessed: bool,
    },
    PluginMention {
        plugin_id: String,
        plugin_title: String,
        plugin_icon: Option<String>,
        source_id: String,
        source_title: String,
        default_icon: Option<String>,
        item: ContributionMentionItem,
        group_first: bool,
        group_truncated: bool,
    },
}

#[derive(Default)]
struct Choices {
    rows: Vec<Choice>,
    feedback: Option<Feedback>,
}

impl Choices {
    fn selection(&self, highlighted: usize, accept: Accept<'_>) -> Option<&Choice> {
        match accept {
            Accept::Enter | Accept::Tab => self.rows.get(highlighted),
            // The same row can acquire a different meaning after a refresh.
            Accept::Click(index, name) => {
                self.rows.get(index).filter(|row| row.click_token() == name)
            }
        }
    }
}

impl Choice {
    fn enabled(&self) -> bool {
        !matches!(self, Self::Computer { computer, .. } if !computer.selectable())
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn name(&self) -> &str {
        match self {
            Self::Slash(spec) => spec.command,
            Self::LiveSlash(cmd) => &cmd.command,
            Self::Computer { computer, .. } => &computer.name,
            Self::BrowseComputers { .. } => "browse-computers",
            Self::Bot { handle, .. } => handle,
            Self::File { path, .. } => path,
            Self::PluginMention { item, .. } => &item.title,
        }
    }

    fn click_token(&self) -> String {
        match self {
            Self::Slash(spec) => spec.command.to_owned(),
            Self::LiveSlash(cmd) => cmd.command.to_string(),
            Self::Computer { computer, .. } => format!(
                "computer:{}",
                computer.host_id.as_deref().unwrap_or("local")
            ),
            Self::BrowseComputers { .. } => "browse-computers".to_owned(),
            Self::Bot { id, .. } => format!("bot:{id}"),
            Self::File { path, folder, .. } => {
                if *folder {
                    format!("{path}/")
                } else {
                    path.to_string()
                }
            }
            Self::PluginMention {
                plugin_id,
                source_id,
                item,
                ..
            } => format!("plugin:{plugin_id}:{source_id}:{}", item.id),
        }
    }
}

fn slash_rows(query: &str) -> Vec<Choice> {
    let query = query.to_ascii_lowercase();
    SLASH_COMMANDS
        .iter()
        .filter(|spec| spec.command[1..].starts_with(&query))
        .map(Choice::Slash)
        .collect()
}

fn file_rows(query: &str, files: Vec<(String, String)>) -> Vec<Choice> {
    let query = query.to_lowercase();
    files
        .into_iter()
        .filter(|(path, _)| path.to_lowercase().contains(&query))
        .map(|(path, scope)| Choice::File {
            path: path.into(),
            scope: scope.into(),
            folder: false,
            accessed: false,
        })
        .collect()
}

fn preview_mention_rows(
    query: &str,
    browse_folder: Option<&str>,
    files: Vec<(String, String)>,
) -> Vec<Choice> {
    let needle = query.replace('\\', "/").to_lowercase();
    // The first screen of a bare @ is the ordered file list. Inferred
    // directories belong to a typed search or explicit folder browsing.
    if browse_folder.is_none() && needle.is_empty() {
        return file_rows("", files);
    }
    if let Some(folder) = browse_folder {
        let prefix = format!("{folder}/");
        if needle.is_empty() {
            let mut child_folders = BTreeSet::<(String, String)>::new();
            let mut child_files = BTreeSet::<(String, String)>::new();
            for (path, scope) in files {
                let Some(rest) = path.strip_prefix(&prefix) else {
                    continue;
                };
                if let Some((dir, _)) = rest.split_once('/') {
                    if !dir.is_empty() {
                        child_folders.insert((format!("{prefix}{dir}"), scope));
                    }
                } else if !rest.is_empty() {
                    child_files.insert((path, scope));
                }
            }
            return child_folders
                .into_iter()
                .map(|(path, scope)| Choice::File {
                    path: path.into(),
                    scope: scope.into(),
                    folder: true,
                    accessed: false,
                })
                .chain(child_files.into_iter().map(|(path, scope)| Choice::File {
                    path: path.into(),
                    scope: scope.into(),
                    folder: false,
                    accessed: false,
                }))
                .collect();
        }
        let scoped: Vec<(String, String)> = files
            .into_iter()
            .filter(|(path, _)| path.starts_with(&prefix))
            .collect();
        let mut folders = BTreeSet::<(String, String)>::new();
        for (path, scope) in &scoped {
            let mut cursor = path.as_str();
            while let Some((parent, _)) = cursor.rsplit_once('/') {
                if parent.len() <= folder.len() || !parent.starts_with(&prefix) {
                    break;
                }
                folders.insert((parent.to_owned(), scope.clone()));
                cursor = parent;
            }
        }
        let mut rows: Vec<Choice> = scoped
            .into_iter()
            .filter(|(path, _)| path[prefix.len()..].to_lowercase().contains(&needle))
            .map(|(path, scope)| Choice::File {
                path: path.into(),
                scope: scope.into(),
                folder: false,
                accessed: false,
            })
            .collect();
        for (dir, scope) in folders {
            let display = format!("{}/", dir[prefix.len()..].to_lowercase());
            if display.contains(&needle) {
                rows.push(Choice::File {
                    path: dir.into(),
                    scope: scope.into(),
                    folder: true,
                    accessed: false,
                });
            }
        }
        return rows;
    }

    let mut folders = BTreeSet::<(String, String)>::new();
    for (path, scope) in &files {
        let mut cursor = path.as_str();
        while let Some((parent, _)) = cursor.rsplit_once('/') {
            if parent.is_empty() {
                break;
            }
            folders.insert((parent.to_owned(), scope.clone()));
            cursor = parent;
        }
    }
    let mut rows = file_rows(&needle, files);
    for (folder, scope) in folders {
        let display = format!("{}/", folder.to_lowercase());
        if display.contains(&needle) {
            rows.push(Choice::File {
                path: folder.into(),
                scope: scope.into(),
                folder: true,
                accessed: false,
            });
        }
    }
    rows
}

#[cfg(test)]
fn replace_mention(text: &str, path: &str) -> Option<String> {
    mentions::replace_mention_at(text, text.len()..text.len(), path, false).map(|(next, _)| next)
}

// Demo/--test-host static commands can clear drafts; only trigger on a leading `/`.
// Live mode keeps inline `/command` and `/skill` detection without clearing text.
fn slash_query_for_mode(text: &str, live: bool) -> Option<&str> {
    if live {
        return active_slash_query(text);
    }
    text.trim_start_matches(' ')
        .strip_prefix('/')
        .filter(|rest| !rest.contains(char::is_whitespace))
}

// Slash completion replaces only the last token in committed text.
fn can_complete(composing: bool, selection: std::ops::Range<usize>, end: usize) -> bool {
    !composing && selection == (end..end)
}

// Mention completion works at any collapsed caret (including mid-sentence), never during
// IME preedit or with a non-empty selection.
fn can_complete_mention(composing: bool, text: &str, selection: std::ops::Range<usize>) -> bool {
    !composing && mentions::active_mention_in_selection(text, selection).is_some()
}

impl Workbench {
    pub(super) fn dismiss_inline_menu(&mut self) {
        if matches!(
            self.composer.open_menu,
            Some(ComposerMenu::Slash | ComposerMenu::Mention)
        ) {
            self.composer.open_menu = None;
            self.composer.clear_mention_browse();
            self.live_market.contributions.clear_mention_search_quiet();
        }
    }

    fn current_mention_scope_key(&self) -> Option<String> {
        let session = self.sessions.get(self.active)?;
        if self.live.is_some() {
            session.workspace_folder().map(str::to_owned)
        } else {
            Some(session.project.clone())
        }
    }

    fn active_mention_span_at_caret(&self, cx: &App) -> Option<(usize, String)> {
        let input = self.composer.input.read(cx);
        if input.is_composing() {
            let committed = self.composer.committed.to_string();
            let caret = mentions::clamp_char_boundary(&committed, input.selected_range().start);
            return mentions::mention_at(&committed, caret)
                .map(|span| (span.start, span.query.to_owned()));
        }
        let text = input.text().to_string();
        mentions::active_mention_in_selection(&text, input.selected_range())
            .map(|span| (span.start, span.query.to_owned()))
    }

    pub(super) fn active_mention_query_at_caret(&self, cx: &App) -> Option<String> {
        self.active_mention_span_at_caret(cx).map(|(_, q)| q)
    }

    pub(super) fn browsing_computers(&self, cx: &App) -> bool {
        self.composer.computer_browse.is_some_and(|(row, start)| {
            self.active == row
                && self
                    .active_mention_span_at_caret(cx)
                    .is_some_and(|(pos, _)| start == pos)
        })
    }

    fn open_computers(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((start, _)) = self.active_mention_span_at_caret(cx) else {
            return false;
        };
        self.composer.clear_mention_browse();
        self.composer.computer_browse = Some((self.active, start));
        self.composer.highlight.reset();
        self.sync_market_contributions_mention_query(None, cx);
        cx.notify();
        true
    }

    fn computer_choices(&self, query: &str, browse: bool) -> Vec<Choice> {
        const INLINE: usize = 4;
        let computers = self.mentionable_computers(query);
        let count = computers.len();
        let visible = if browse || count <= INLINE {
            count
        } else if query.trim().is_empty() {
            INLINE - 1
        } else {
            INLINE
        };
        let mut rows: Vec<_> = computers
            .into_iter()
            .take(visible)
            .enumerate()
            .map(|(i, computer)| Choice::Computer {
                computer,
                group_first: i == 0 && !browse,
            })
            .collect();
        if visible < count {
            rows.push(Choice::BrowseComputers { count });
        }
        rows
    }

    pub(super) fn active_mention_browse_folder(&self, cx: &App) -> Option<String> {
        if self.composer.open_menu != Some(ComposerMenu::Mention) {
            return None;
        }
        let browse = self.composer.mention_browse.as_ref()?;
        if browse.session != self.active {
            return None;
        }
        let scope_key = self.current_mention_scope_key()?;
        if browse.scope_key != scope_key {
            return None;
        }
        let (start, _) = self.active_mention_span_at_caret(cx)?;
        if browse.start != start {
            return None;
        }
        mentions::format_mention_token(&browse.folder, true, None)?;
        Some(browse.folder.clone())
    }

    pub(super) fn apply_mention_restore_or_reset(&mut self, cx: &App) {
        if self.composer.open_menu == Some(ComposerMenu::Mention)
            && self.composer.mention_restore.is_some()
        {
            let choices = self.inline_choices(cx);
            if choices
                .feedback
                .is_some_and(|f| matches!(f, Feedback::Loading | Feedback::Connecting))
            {
                return;
            }
            if let Some(target) = self.composer.mention_restore.take()
                && let Some(idx) = choices
                    .rows
                    .iter()
                    .position(|row| row.click_token() == target)
            {
                self.composer.highlight.select(idx);
                return;
            }
        }
        self.composer.highlight.reset();
    }

    pub(super) fn open_mention_folder(
        &mut self,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.composer.open_menu != Some(ComposerMenu::Mention)
            || !self.composer.editor_focused(window, cx)
            || !self.inline_open(cx)
            || mentions::format_mention_token(folder, true, None).is_none()
        {
            return false;
        }
        let Some(scope_key) = self.current_mention_scope_key() else {
            return false;
        };
        let text = self.composer.value(cx);
        let selection = self.composer.input.read(cx).selected_range();
        let Some(span) = mentions::active_mention_in_selection(&text, selection.clone()) else {
            return false;
        };
        let span_start = span.start;
        let had_query = !span.query.is_empty();
        self.composer.mention_browse = Some(MentionBrowse {
            session: self.active,
            scope_key,
            start: span_start,
            folder: folder.to_owned(),
        });
        self.composer.mention_restore = None;
        if had_query
            && let Some((updated, caret, _)) = mentions::clear_mention_query(&text, selection)
        {
            self.composer
                .replace_draft_preserving_menu(updated, caret..caret, window, cx);
        }
        if self.live.is_some() {
            self.prepare_mention_list("", Some(folder), false, window, cx);
            self.sync_market_contributions_mention_query(None, cx);
        }
        self.composer.highlight.reset();
        self.composer.focus(window, cx);
        cx.notify();
        true
    }

    pub(super) fn navigate_mention_up(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.composer.open_menu != Some(ComposerMenu::Mention)
            || !self.composer.editor_focused(window, cx)
            || !self.inline_open(cx)
        {
            return false;
        }
        if self.browsing_computers(cx) {
            self.composer.computer_browse = None;
            let choices = self.inline_choices(cx);
            if let Some(index) = choices
                .rows
                .iter()
                .position(|row| matches!(row, Choice::BrowseComputers { .. }))
            {
                self.composer.highlight.select(index);
            } else {
                self.composer.highlight.reset();
            }
            cx.notify();
            return true;
        }
        let Some(current_folder) = self.active_mention_browse_folder(cx) else {
            return false;
        };
        let text = self.composer.value(cx);
        let selection = self.composer.input.read(cx).selected_range();
        let Some(span) = mentions::active_mention_in_selection(&text, selection.clone()) else {
            return false;
        };
        let had_query = !span.query.is_empty();
        self.composer.mention_restore = Some(format!("{current_folder}/"));
        let next_folder = mentions::parent_folder_path(&current_folder);
        if let Some(parent) = next_folder.clone() {
            if let Some(browse) = self.composer.mention_browse.as_mut() {
                browse.folder = parent;
            }
        } else {
            self.composer.mention_browse = None;
        }
        if had_query
            && let Some((updated, caret, _)) = mentions::clear_mention_query(&text, selection)
        {
            self.composer
                .replace_draft_preserving_menu(updated, caret..caret, window, cx);
        }
        if self.live.is_some() {
            self.prepare_mention_list("", next_folder.as_deref(), false, window, cx);
            if next_folder.is_none() {
                self.sync_market_contributions_mention_query(Some(""), cx);
            } else {
                self.sync_market_contributions_mention_query(None, cx);
            }
        }
        self.apply_mention_restore_or_reset(cx);
        self.composer.focus(window, cx);
        cx.notify();
        true
    }

    pub(super) fn step_mention_folder(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.composer.open_menu != Some(ComposerMenu::Mention)
            || !self.composer.editor_focused(window, cx)
            || !self.inline_open(cx)
        {
            return false;
        }
        let text = self.composer.value(cx);
        let selection = self.composer.input.read(cx).selected_range();
        let Some(span) = mentions::active_mention_in_selection(&text, selection.clone()) else {
            return false;
        };
        let has_browse =
            self.active_mention_browse_folder(cx).is_some() || self.browsing_computers(cx);
        let choices = self.inline_choices(cx);
        let folder_path = match choices.rows.get(self.composer.highlight.index) {
            Some(Choice::BrowseComputers { .. }) if forward && !self.composer.is_composing(cx) => {
                return self.open_computers(cx);
            }
            Some(Choice::File {
                path, folder: true, ..
            }) => Some(path.to_string()),
            _ => None,
        };
        match mentions::resolve_mention_arrow(mentions::MentionArrowInput {
            forward,
            mention_open: true,
            composing: self.composer.is_composing(cx),
            text: &text,
            selection,
            query: span.query,
            has_browse_folder: has_browse,
            active_is_folder: folder_path.is_some(),
        }) {
            mentions::MentionArrowAction::EnterFolder => {
                folder_path.is_some_and(|path| self.open_mention_folder(&path, window, cx))
            }
            mentions::MentionArrowAction::NavigateUp => self.navigate_mention_up(window, cx),
            mentions::MentionArrowAction::None => false,
        }
    }

    pub(super) fn sync_inline_trigger_menu(
        &mut self,
        text: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let selection = self.composer.input.read(cx).selected_range();
        let at_end = selection == (text.len()..text.len());
        if at_end && slash_query_for_mode(text, self.live.is_some()).is_some() {
            // File commands can change outside Kettu between menu openings.
            if self.live.is_some() && self.composer.open_menu != Some(ComposerMenu::Slash) {
                self.live_commands.invalidate(self.active);
            }
            self.composer.open_menu = Some(ComposerMenu::Slash);
            self.composer.clear_mention_browse();
            self.live_market.contributions.clear_mention_search_quiet();
            if self.live.is_some() {
                self.prepare_live_commands(false, window, cx);
            }
            self.composer.highlight.reset();
        } else if let Some(span) = mentions::active_mention_in_selection(text, selection) {
            self.composer.open_menu = Some(ComposerMenu::Mention);
            let scope_key = self.current_mention_scope_key();
            let keep_browse = self.composer.mention_browse.as_ref().is_some_and(|b| {
                b.session == self.active
                    && scope_key.as_deref() == Some(b.scope_key.as_str())
                    && b.start == span.start
            });
            if !keep_browse {
                self.composer.mention_browse = None;
            }
            if self.composer.computer_browse == Some((self.active, span.start)) {
                self.composer.highlight.reset();
                return;
            }
            self.composer.computer_browse = None;
            let browse = self.active_mention_browse_folder(cx);
            if self.live.is_some() {
                // A keyboard choice can arrive before the next paint.
                self.prepare_mention_list(span.query, browse.as_deref(), false, window, cx);
                if browse.is_none() {
                    self.ensure_live_bots_for_mentions(cx);
                    self.sync_market_contributions_mention_query(Some(span.query), cx);
                } else {
                    self.sync_market_contributions_mention_query(None, cx);
                }
            }
            self.apply_mention_restore_or_reset(cx);
        } else {
            self.dismiss_inline_menu();
        }
    }

    fn inline_choices(&self, cx: &App) -> Choices {
        let text = self.composer.value(cx);
        let rows = match self.composer.open_menu {
            Some(ComposerMenu::Slash) => {
                let Some(query) = slash_query_for_mode(&text, self.live.is_some()) else {
                    return Choices::default();
                };
                if self.live.is_some() {
                    return self.live_slash_choices(query);
                }
                slash_rows(query)
            }
            Some(ComposerMenu::Mention) => {
                let Some(query) = self.active_mention_query_at_caret(cx) else {
                    return Choices::default();
                };
                let browse = self.active_mention_browse_folder(cx);
                if self.live.is_some() {
                    if self.browsing_computers(cx) {
                        return Choices {
                            rows: self.computer_choices(&query, true),
                            feedback: None,
                        };
                    }
                    let mut choices = self.live_mention_choices(&query, browse.as_deref());
                    if browse.is_none() {
                        let computers = self.computer_choices(&query, false);
                        if !computers.is_empty()
                            && matches!(choices.feedback, Some(Feedback::SelectProject))
                        {
                            choices.feedback = None;
                        }
                        choices.rows.extend(computers);
                        let bot_rows = self.mentionable_bots_for_active(&query);
                        if !bot_rows.is_empty() {
                            if matches!(choices.feedback, Some(Feedback::SelectProject)) {
                                choices.feedback = None;
                            }
                            let mut prefixed =
                                Vec::with_capacity(bot_rows.len() + choices.rows.len());
                            for (i, bot) in bot_rows.into_iter().enumerate() {
                                let raster = self
                                    .live_bots
                                    .bots
                                    .iter()
                                    .find(|b| b.id == bot.id)
                                    .and_then(|b| self.live_bots.avatar_image_for(b))
                                    .cloned();
                                prefixed.push(Choice::Bot {
                                    id: bot.id,
                                    name: bot.name,
                                    handle: bot.handle,
                                    avatar: bot.avatar,
                                    raster,
                                    paused: bot.paused,
                                    group_first: i == 0,
                                });
                            }
                            prefixed.append(&mut choices.rows);
                            choices.rows = prefixed;
                        }
                        for group in self.market_contributions_mention_groups() {
                            for (i, item) in group.items.into_iter().enumerate() {
                                choices.rows.push(Choice::PluginMention {
                                    plugin_id: group.plugin_id.clone(),
                                    plugin_title: group.plugin_title.clone(),
                                    plugin_icon: group.plugin_icon.clone(),
                                    source_id: group.source_id.clone(),
                                    source_title: group.source_title.clone(),
                                    default_icon: group.default_icon.clone(),
                                    item,
                                    group_first: i == 0,
                                    group_truncated: group.truncated,
                                });
                            }
                        }
                    }
                    return choices;
                }
                preview_mention_rows(&query, browse.as_deref(), self.preview_mention_candidates())
            }
            _ => Vec::new(),
        };
        Choices {
            rows,
            feedback: None,
        }
    }

    pub(super) fn inline_open(&self, cx: &App) -> bool {
        let Some(kind) = self.composer.open_menu else {
            return false;
        };
        let input = self.composer.input.read(cx);
        match kind {
            ComposerMenu::Slash => can_complete(
                input.is_composing(),
                input.selected_range(),
                input.text().len(),
            ),
            ComposerMenu::Mention => {
                if input.is_composing() {
                    return false;
                }
                let text = input.text().to_string();
                can_complete_mention(false, &text, input.selected_range())
            }
            _ => false,
        }
    }

    pub(super) fn step_inline(&mut self, down: bool, window: &Window, cx: &mut Context<Self>) {
        if self.composer.editor_focused(window, cx) && self.inline_open(cx) {
            let choices = self.inline_choices(cx);
            let count = choices.rows.len();
            if self.composer.highlight.step(count, down) {
                for _ in 1..count {
                    if choices.rows[self.composer.highlight.index].enabled() {
                        break;
                    }
                    self.composer.highlight.step(count, down);
                }
                cx.stop_propagation();
                cx.notify();
            }
        }
    }

    pub(super) fn accept_inline(
        &mut self,
        accept: Accept<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.composer.editor_focused(window, cx) || !self.inline_open(cx) {
            return false;
        }
        let text = self.composer.value(cx);
        let selection = self.composer.input.read(cx).selected_range();
        let choices = self.inline_choices(cx);
        let Some(choice) = choices.selection(self.composer.highlight.index, accept) else {
            if matches!(accept, Accept::Enter) {
                if let Some(feedback) = choices.feedback {
                    if feedback.retryable() && feedback.blocks_submit() {
                        if self.composer.open_menu == Some(ComposerMenu::Slash) {
                            self.retry_live_commands(window, cx);
                        } else {
                            self.retry_live_mentions(window, cx);
                        }
                    }
                    return feedback.blocks_submit();
                }
                if self.active_mention_browse_folder(cx).is_some() || self.browsing_computers(cx) {
                    return true;
                }
            }
            return false;
        };
        match choice {
            Choice::Slash(spec) => self.apply_slash_command(spec.command, window, cx),
            Choice::LiveSlash(cmd) => return self.apply_live_slash_choice(cmd, window, cx),
            Choice::BrowseComputers { .. } => return self.open_computers(cx),
            Choice::Computer { computer, .. } => {
                if computer.selectable() {
                    self.insert_computer(computer, window, cx);
                }
            }
            Choice::Bot { id, handle, .. } => {
                let Some((updated, caret)) =
                    super::bot_mentions::replace_bot_mention_at(&text, selection, handle)
                else {
                    return false;
                };
                if super::bot_mentions::parse_leading_bot_mention(&updated)
                    .is_some_and(|mention| mention.handle.eq_ignore_ascii_case(handle))
                {
                    self.composer.bot_handoff.preferred =
                        Some((self.active, handle.to_owned(), id.to_owned()));
                }
                self.composer
                    .set_value_with_selection(updated, caret..caret, window, cx);
                self.composer.focus(window, cx);
                cx.notify();
            }
            Choice::File { path, folder, .. } => {
                if matches!(accept, Accept::Tab) && *folder {
                    let folder_path = path.to_string();
                    return self.open_mention_folder(&folder_path, window, cx);
                }
                let Some((updated, caret)) =
                    mentions::replace_mention_at(&text, selection, path, *folder)
                else {
                    return false;
                };
                self.composer
                    .set_value_with_selection(updated, caret..caret, window, cx);
                self.composer.focus(window, cx);
                cx.notify();
            }
            Choice::PluginMention {
                plugin_id,
                source_id,
                item,
                ..
            } => {
                let Some((updated, caret)) = self.apply_market_contributions_mention_at(
                    plugin_id.clone(),
                    source_id.clone(),
                    item.clone(),
                    &text,
                    selection,
                    cx,
                ) else {
                    return true;
                };
                self.composer
                    .set_value_with_selection(updated, caret..caret, window, cx);
                self.composer.open_menu = None;
                self.composer.clear_mention_browse();
                self.composer.focus(window, cx);
                cx.notify();
            }
        }
        true
    }

    pub(super) fn render_inline_popover(
        &self,
        kind: ComposerMenu,
        width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = self.theme;
        let slash = kind == ComposerMenu::Slash;
        let browse_folder = if slash {
            None
        } else {
            self.active_mention_browse_folder(cx)
        };
        let active_query = if slash {
            None
        } else {
            self.active_mention_query_at_caret(cx)
        };
        let browsing_computers = !slash && self.browsing_computers(cx);
        let (menu_id, item_id, heading, empty) = if browsing_computers {
            (
                "composer-menu-mention",
                "composer-mention-item",
                t.tr("Computers", "电脑"),
                t.tr("No matching computers", "没有匹配的电脑"),
            )
        } else if slash {
            (
                "composer-menu-slash",
                "composer-slash-item",
                t.tr("Commands", "命令"),
                t.tr("No matching commands", "没有匹配的命令"),
            )
        } else {
            let empty_label =
                if browse_folder.is_some() && active_query.as_deref().is_none_or(str::is_empty) {
                    t.tr("This folder is empty", "此文件夹为空")
                } else {
                    t.tr("No matching files or folders", "没有匹配的文件或文件夹")
                };
            (
                "composer-menu-mention",
                "composer-mention-item",
                t.tr("Files & folders", "文件与文件夹"),
                empty_label,
            )
        };
        let choices = self.inline_choices(cx);
        if slash
            && self.live.is_some()
            && self.sessions[self.active].is_draft()
            && choices.rows.is_empty()
            && choices.feedback.is_none()
        {
            return gpui::Empty.into_any_element();
        }
        let has_bot_rows = !slash
            && browse_folder.is_none()
            && choices
                .rows
                .iter()
                .any(|choice| matches!(choice, Choice::Bot { .. }));
        let show_bot_direct_hint = has_bot_rows && self.supports_bot_direct_handoff(self.active);
        let plugin_notes: Vec<(String, bool, Option<ContributionError>)> =
            if !slash && !browsing_computers && self.live.is_some() && browse_folder.is_none() {
                self.market_contributions_mention_groups()
                    .into_iter()
                    .filter(|g| g.items.is_empty() && (g.searching || g.error.is_some()))
                    .map(|g| {
                        let heading = if g.source_title.is_empty() {
                            g.plugin_title
                        } else if g.plugin_title.is_empty() || g.plugin_title == g.source_title {
                            g.source_title
                        } else {
                            format!("{} · {}", g.plugin_title, g.source_title)
                        };
                        (heading, g.searching, g.error)
                    })
                    .collect()
            } else {
                Vec::new()
            };
        let revision = self.composer.highlight.revision;
        let active = self.active;
        let crumb = browse_folder
            .as_ref()
            .map(|folder| format!("{folder}/"))
            .or_else(|| browsing_computers.then(|| heading.to_owned()));
        let header = if let Some(crumb) = crumb {
            row()
                .px(px(6.))
                .py(px(3.))
                .gap(px(4.))
                .border_b_1()
                .border_color(t.c("border-subtle"))
                .child(
                    div()
                        .id("composer-mention-back")
                        .role(Role::Button)
                        .aria_label(if browsing_computers {
                            t.tr("Back", "返回")
                        } else {
                            t.tr("Parent folder", "返回上级目录")
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(20.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_mouse_down(gpui::MouseButton::Left, |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if this.active == active
                                && this.composer.open_menu == Some(ComposerMenu::Mention)
                                && this.composer.highlight.revision == revision
                            {
                                this.navigate_mention_up(window, cx);
                            }
                        }))
                        .child(icon("ArrowLeft01Icon", 13., t.c("text-secondary"))),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-secondary"))
                        .child(crumb),
                )
        } else {
            row().px(px(8.)).py(px(4.)).child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-tertiary"))
                    .child(heading),
            )
        };
        let mut panel = col().gap(px(2.));
        if !has_bot_rows
            && (browsing_computers
                || !matches!(choices.rows.first(), Some(Choice::Computer { .. })))
        {
            panel = panel.child(header);
        }
        if let Some(feedback) = choices.feedback {
            let label = feedback.label(t);
            let status_id = if slash {
                "composer-slash-status"
            } else {
                "composer-mention-status"
            };
            let status = div()
                .id(status_id)
                .px(px(8.))
                .py(px(6.))
                .text_size(px(12.))
                .text_color(t.c(if feedback.error() {
                    "danger"
                } else {
                    "text-tertiary"
                }))
                .aria_label(label)
                .child(label)
                .when(!feedback.retryable(), |d| d.role(Role::Status))
                .when(feedback.retryable(), |d| {
                    d.role(Role::Button)
                        .cursor_pointer()
                        .rounded(px(8.))
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                            window.prevent_default()
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if this.composer.highlight.revision == revision {
                                if slash {
                                    this.retry_live_commands(window, cx);
                                } else {
                                    this.retry_live_mentions(window, cx);
                                }
                            }
                        }))
                });
            panel = panel.child(status);
        }
        if choices.rows.is_empty()
            && plugin_notes.is_empty()
            && choices.feedback.is_none_or(Feedback::partial)
        {
            panel = panel.child(
                div()
                    .px(px(8.))
                    .py(px(6.))
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .child(empty),
            );
        } else if !choices.rows.is_empty() {
            let highlight = &self.composer.highlight;
            let mut list = col()
                .id("composer-completions")
                .role(Role::ListBox)
                .aria_label(heading)
                .gap(px(2.))
                .max_h(px(if slash { 280. } else { 340. }))
                .overflow_y_scroll()
                .track_scroll(&highlight.scroll);
            let mono = self.settings.code_family();
            let mut first_file_seen = false;
            for (idx, choice) in choices.rows.into_iter().enumerate() {
                let enabled = choice.enabled();
                let selected = enabled && idx == highlight.index;
                let name = choice.click_token();
                let line = row();
                #[cfg(feature = "visual-tests")]
                let line = crate::ui::test_target(line, &format!("{item_id}-{idx}"));
                let line = line
                    .id((item_id, idx))
                    .role(Role::ListBoxOption)
                    .aria_label(name.clone())
                    .aria_selected(selected)
                    .flex_shrink_0()
                    .px(px(8.))
                    .gap(px(8.))
                    .rounded(px(8.))
                    .justify_between()
                    .when(enabled, |d| d.cursor_pointer())
                    .when(!enabled, |d| d.opacity(0.55))
                    .when(selected, |d| d.bg(t.c("bg-hover")).aria_active_descendant())
                    .on_mouse_move(cx.listener(move |this, _, window, cx| {
                        if enabled
                            && this.active == active
                            && this.composer.open_menu == Some(kind)
                            && this.composer.highlight.revision == revision
                            && this.composer.editor_focused(window, cx)
                            && this.inline_open(cx)
                            && this.composer.highlight.index != idx
                        {
                            this.composer.highlight.index = idx;
                            cx.notify();
                        }
                    }))
                    .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                        window.prevent_default()
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.active == active
                            && this.composer.open_menu == Some(kind)
                            && this.composer.highlight.revision == revision
                        {
                            this.accept_inline(Accept::Click(idx, &name), window, cx);
                        }
                    }));
                let is_bot_group_first = matches!(
                    &choice,
                    Choice::Bot {
                        group_first: true,
                        ..
                    }
                );
                let is_first_file_after_bots =
                    if has_bot_rows && !first_file_seen && matches!(&choice, Choice::File { .. }) {
                        first_file_seen = true;
                        true
                    } else {
                        false
                    };
                let group_header: Option<(String, Option<String>, bool)> = match &choice {
                    Choice::Computer {
                        group_first: true, ..
                    } => Some((t.tr("Computers", "电脑").to_owned(), None, false)),
                    Choice::PluginMention {
                        plugin_title,
                        plugin_icon,
                        source_title,
                        group_first: true,
                        group_truncated,
                        ..
                    } => {
                        let label = if source_title.is_empty() {
                            plugin_title.clone()
                        } else if plugin_title.is_empty() || plugin_title == source_title {
                            source_title.clone()
                        } else {
                            format!("{plugin_title} · {source_title}")
                        };
                        Some((label, plugin_icon.clone(), *group_truncated))
                    }
                    _ => None,
                };
                let line = match choice {
                    Choice::Slash(spec) => line
                        .py(px(6.))
                        .aria_description(t.tr(spec.desc_en, spec.desc_zh))
                        .child(
                            col()
                                .min_w_0()
                                .flex_1()
                                .gap(px(1.))
                                .child(
                                    div()
                                        .text_size(px(t.ui))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("control-on"))
                                        .child(spec.command),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.c("text-tertiary"))
                                        .truncate()
                                        .child(t.tr(spec.desc_en, spec.desc_zh)),
                                ),
                        )
                        .child(
                            div()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded(px(5.))
                                .bg(t.c("bg-subtle"))
                                .text_size(px(11.))
                                .text_color(t.c("text-tertiary"))
                                .child(spec.source),
                        ),
                    Choice::LiveSlash(cmd) => {
                        let is_skill = cmd.kind == CommandKind::Skill;
                        let source_label = cmd.source.label(t);
                        let desc = cmd.description.clone();
                        let hint = cmd.input_hint.clone();
                        line.py(px(6.))
                            .aria_description(if desc.is_empty() {
                                source_label.clone()
                            } else {
                                desc.clone()
                            })
                            .child(
                                col()
                                    .min_w_0()
                                    .flex_1()
                                    .gap(px(1.))
                                    .child(
                                        row()
                                            .gap(px(5.))
                                            .min_w_0()
                                            .when(is_skill, |r| {
                                                r.child(icon(
                                                    "SparklesIcon",
                                                    12.,
                                                    t.c("control-on"),
                                                ))
                                            })
                                            .child(
                                                div()
                                                    .text_size(px(t.ui))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(t.c("control-on"))
                                                    .truncate()
                                                    .child(cmd.command),
                                            )
                                            .when_some(hint, |r, hint| {
                                                r.child(
                                                    div()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_size(px(11.5))
                                                        .text_color(t.c("text-tertiary"))
                                                        .child(hint),
                                                )
                                            }),
                                    )
                                    .when(!desc.is_empty(), |c| {
                                        c.child(
                                            div()
                                                .text_size(px(11.5))
                                                .text_color(t.c("text-tertiary"))
                                                .truncate()
                                                .child(desc),
                                        )
                                    }),
                            )
                            .child(
                                row()
                                    .gap(px(4.))
                                    .flex_shrink_0()
                                    .when(is_skill, |r| {
                                        r.child(
                                            div()
                                                .px(px(5.))
                                                .py(px(1.))
                                                .rounded(px(5.))
                                                .bg(t.c("control-on-tint"))
                                                .text_size(px(10.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("control-on"))
                                                .child(t.tr("Skill", "技能")),
                                        )
                                    })
                                    .child(
                                        div()
                                            .max_w(px(108.))
                                            .truncate()
                                            .px(px(6.))
                                            .py(px(1.))
                                            .rounded(px(5.))
                                            .bg(t.c("bg-subtle"))
                                            .text_size(px(11.))
                                            .text_color(t.c("text-tertiary"))
                                            .child(source_label),
                                    ),
                            )
                    }
                    Choice::Computer { computer, .. } => {
                        let status = computer.label(t);
                        line.h(px(30.))
                            .aria_label(format!("{} ({status})", computer.name))
                            .child(icon(
                                crate::hosts_live::platform_icon(&computer.platform),
                                16.,
                                t.c("text-secondary"),
                            ))
                            .child(
                                row()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-primary"))
                                            .child(computer.name),
                                    )
                                    .when_some(computer.host_name, |r, name| {
                                        r.child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .text_size(px(11.))
                                                .text_color(t.c("text-tertiary"))
                                                .child(name),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.))
                                    .text_color(t.c("text-secondary"))
                                    .child(status),
                            )
                    }
                    Choice::BrowseComputers { count } => {
                        let label = format!("{} ({count})", t.tr("Browse computers", "浏览电脑"));
                        line.h(px(30.))
                            .aria_label(label.clone())
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-secondary"))
                                    .child(label),
                            )
                            .child(icon("ArrowRight01Icon", 13., t.c("text-tertiary")))
                    }
                    Choice::Bot {
                        name: bot_name,
                        handle,
                        avatar,
                        raster,
                        paused,
                        ..
                    } => {
                        let avatar_el =
                            render_bot_avatar(&avatar, &bot_name, raster.as_ref(), 20., t);
                        let handle_text = format!("@{handle}");
                        line.h(px(30.))
                            .aria_label(format!("{bot_name} ({handle_text})"))
                            .aria_description(handle_text.clone())
                            .child(
                                row().gap(px(8.)).min_w_0().flex_1().child(avatar_el).child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-primary"))
                                        .child(bot_name),
                                ),
                            )
                            .child(
                                row()
                                    .gap(px(5.))
                                    .flex_shrink_0()
                                    .when(paused, |r| {
                                        r.child(
                                            div()
                                                .px(px(5.))
                                                .py(px(1.))
                                                .rounded(px(5.))
                                                .bg(t.c("bg-subtle"))
                                                .text_size(px(10.5))
                                                .text_color(t.c("text-tertiary"))
                                                .child(t.tr("Paused", "已暂停")),
                                        )
                                    })
                                    .child(
                                        div()
                                            .font_family(mono)
                                            .text_size(px(11.))
                                            .text_color(t.c("text-tertiary"))
                                            .child(handle_text),
                                    ),
                            )
                    }
                    Choice::File {
                        path,
                        scope,
                        folder,
                        accessed,
                    } => {
                        let open_folder_path = path.to_string();
                        let display = SharedString::from(mentions::child_display_label(
                            &path,
                            browse_folder.as_deref(),
                            folder,
                        ));
                        let glyph = if folder { "Folder01Icon" } else { "File02Icon" };
                        let folder_badge = t.tr("Folder", "文件夹");
                        let recent_badge = t.tr("Recent", "近期");
                        line.h(px(30.))
                            .aria_description(if folder {
                                SharedString::from(format!("{folder_badge} · {scope}"))
                            } else {
                                scope.clone()
                            })
                            .child(
                                row()
                                    .gap(px(7.))
                                    .min_w_0()
                                    .flex_1()
                                    .child(icon(glyph, 14., t.c("text-secondary")))
                                    .child(div().text_size(px(12.5)).truncate().child(display)),
                            )
                            .child(
                                row()
                                    .gap(px(4.))
                                    .flex_shrink_0()
                                    .when(accessed, |r| {
                                        r.child(
                                            div()
                                                .px(px(5.))
                                                .py(px(1.))
                                                .rounded(px(5.))
                                                .bg(t.c("control-on-tint"))
                                                .text_size(px(10.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("control-on"))
                                                .child(recent_badge),
                                        )
                                    })
                                    .when(folder, |r| {
                                        r.child(
                                            div()
                                                .px(px(5.))
                                                .py(px(1.))
                                                .rounded(px(5.))
                                                .bg(t.c("bg-subtle"))
                                                .text_size(px(10.5))
                                                .text_color(t.c("text-tertiary"))
                                                .child(folder_badge),
                                        )
                                        .child(
                                            div()
                                                .id(("composer-mention-open", idx))
                                                .role(Role::Button)
                                                .aria_label(t.tr("Browse folder", "浏览文件夹"))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .size(px(20.))
                                                .rounded(px(5.))
                                                .cursor_pointer()
                                                .hover(|s| s.bg(t.c("bg-selected")))
                                                .on_mouse_down(
                                                    gpui::MouseButton::Left,
                                                    |_, window, cx| {
                                                        window.prevent_default();
                                                        cx.stop_propagation();
                                                    },
                                                )
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        cx.stop_propagation();
                                                        if this.active == active
                                                            && this.composer.open_menu == Some(kind)
                                                            && this.composer.highlight.revision
                                                                == revision
                                                        {
                                                            this.open_mention_folder(
                                                                &open_folder_path,
                                                                window,
                                                                cx,
                                                            );
                                                        }
                                                    },
                                                ))
                                                .child(icon(
                                                    "ArrowRight01Icon",
                                                    12.,
                                                    t.c("text-tertiary"),
                                                )),
                                        )
                                    })
                                    .when(!folder, |r| {
                                        r.child(
                                            div()
                                                .max_w(px(96.))
                                                .truncate()
                                                .text_size(px(11.))
                                                .text_color(t.c("text-tertiary"))
                                                .child(scope),
                                        )
                                    }),
                            )
                    }
                    Choice::PluginMention {
                        default_icon, item, ..
                    } => {
                        let glyph = contribution_icon_name(
                            item.icon.as_deref().or(default_icon.as_deref()),
                            "Tag01Icon",
                        );
                        let end_text = item
                            .end
                            .clone()
                            .unwrap_or_else(|| format!("@{}", item.word));
                        let sub = item.subtitle.clone().unwrap_or_default();
                        line.py(px(5.))
                            .aria_description(if sub.is_empty() {
                                end_text.clone()
                            } else {
                                sub.clone()
                            })
                            .child(
                                row()
                                    .gap(px(7.))
                                    .min_w_0()
                                    .flex_1()
                                    .child(icon(glyph, 14., t.c("text-secondary")))
                                    .child(
                                        col()
                                            .min_w_0()
                                            .flex_1()
                                            .gap(px(1.))
                                            .child(
                                                div()
                                                    .text_size(px(12.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(t.c("text-primary"))
                                                    .truncate()
                                                    .child(item.title),
                                            )
                                            .when(!sub.is_empty(), |c| {
                                                c.child(
                                                    div()
                                                        .text_size(px(11.))
                                                        .text_color(t.c("text-tertiary"))
                                                        .truncate()
                                                        .child(sub),
                                                )
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .max_w(px(108.))
                                    .flex_shrink_0()
                                    .truncate()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded(px(5.))
                                    .bg(t.c("bg-subtle"))
                                    .text_size(px(10.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(end_text),
                            )
                    }
                };
                if is_bot_group_first {
                    list = list.child(
                        col()
                            .w_full()
                            .gap(px(2.))
                            .child(
                                row()
                                    .w_full()
                                    .justify_between()
                                    .gap(px(8.))
                                    .px(px(8.))
                                    .py(px(3.))
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-tertiary"))
                                            .child(t.tr("Bots", "Bot")),
                                    )
                                    .when(show_bot_direct_hint, |r| {
                                        r.child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .text_size(px(10.5))
                                                .text_color(t.c("text-tertiary"))
                                                .child(t.tr(
                                                    "Start with @ to hand off directly",
                                                    "句首 @ 直达 Bot",
                                                )),
                                        )
                                    }),
                            )
                            .child(line),
                    );
                } else if is_first_file_after_bots {
                    list = list.child(
                        col()
                            .w_full()
                            .gap(px(2.))
                            .pt(px(4.))
                            .child(
                                row()
                                    .w_full()
                                    .px(px(8.))
                                    .pt(px(5.))
                                    .pb(px(2.))
                                    .border_t_1()
                                    .border_color(t.c("border-subtle"))
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-tertiary"))
                                            .child(heading),
                                    ),
                            )
                            .child(line),
                    );
                } else if let Some((label, plugin_icon, group_truncated)) = group_header {
                    let decoded_icon = plugin_icon
                        .as_deref()
                        .and_then(|url| self.cached_contribution_image(url, 28, 28, true));
                    list = list.child(
                        col()
                            .w_full()
                            .gap(px(2.))
                            .pt(px(if idx == 0 { 0. } else { 4. }))
                            .child(
                                row()
                                    .w_full()
                                    .justify_between()
                                    .gap(px(6.))
                                    .px(px(8.))
                                    .py(px(2.))
                                    .border_t_1()
                                    .border_color(if idx == 0 {
                                        gpui::transparent_black()
                                    } else {
                                        t.c("border-subtle")
                                    })
                                    .child(
                                        row()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(5.))
                                            .when_some(decoded_icon, |r, im| {
                                                r.child(
                                                    div()
                                                        .size(px(14.))
                                                        .rounded(px(3.))
                                                        .overflow_hidden()
                                                        .flex_shrink_0()
                                                        .child(
                                                            gpui::img(im)
                                                                .size_full()
                                                                .object_fit(gpui::ObjectFit::Cover),
                                                        ),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .text_size(px(11.))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(t.c("text-tertiary"))
                                                    .truncate()
                                                    .child(label),
                                            ),
                                    )
                                    .when(group_truncated, |r| {
                                        r.child(
                                            div()
                                                .flex_shrink_0()
                                                .text_size(px(10.5))
                                                .text_color(t.c("text-tertiary"))
                                                .child(t.tr("Type to filter", "继续输入筛选")),
                                        )
                                    }),
                            )
                            .child(line),
                    );
                } else {
                    list = list.child(line);
                }
            }
            panel = panel.child(div().relative().child(list).child(scrollbar(
                "composer-completions-scroll",
                &highlight.scroll,
                t,
            )));
        }
        for (group_heading, searching, err) in plugin_notes {
            let note_text = if searching {
                t.tr("Searching…", "搜索中…").to_owned()
            } else if let Some(err) = err {
                if matches!(err.code.as_str(), "failed" | "invalid")
                    && let Some(detail) = err.detail
                {
                    detail
                } else {
                    contribution_error_label(&err.code, t).to_owned()
                }
            } else {
                continue;
            };
            panel = panel.child(
                row()
                    .w_full()
                    .px(px(8.))
                    .py(px(4.))
                    .gap(px(6.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-tertiary"))
                            .truncate()
                            .child(group_heading),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(if searching {
                                t.c("text-tertiary")
                            } else {
                                t.c("danger")
                            })
                            .child(note_text),
                    ),
            );
        }
        self.render_popup_surface(
            kind,
            menu_id,
            gpui::Anchor::BottomLeft,
            (width - 20.).clamp(220., if slash { 380. } else { 340. }),
            panel,
            cx,
        )
        .into_any_element()
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn highlighted_completion(&self, cx: &App) -> Option<String> {
        self.inline_choices(cx)
            .rows
            .get(self.composer.highlight.index)
            .map(Choice::click_token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn down_selects_review_and_a_new_slash_query_starts_at_the_first_match() {
        let rows = slash_rows("");
        let mut highlight = Highlight::default();
        assert_eq!(rows[highlight.index].name(), "/compact");
        assert!(highlight.step(rows.len(), true));
        assert_eq!(rows[highlight.index].name(), "/review");
        highlight.reset();
        let filtered = slash_rows("C");
        assert_eq!(filtered[highlight.index].name(), "/compact");
        assert!(highlight.step(filtered.len(), false));
        assert_eq!(filtered[highlight.index].name(), "/clear");
        assert!(highlight.step(filtered.len(), true));
        assert_eq!(filtered[highlight.index].name(), "/compact");
    }

    #[test]
    fn file_navigation_uses_filtered_order_and_leaves_empty_results_to_the_editor() {
        let files = super::super::project_files("habit-tracker")
            .iter()
            .map(|path| (path.to_string(), "habit-tracker".to_owned()))
            .collect();
        let rows = file_rows("SRC/", files);
        let mut highlight = Highlight::default();
        assert!(highlight.step(rows.len(), false));
        assert_eq!(rows[highlight.index].name(), "src/streaks.ts");
        assert!(highlight.step(rows.len(), true));
        assert_eq!(rows[highlight.index].name(), "src/report.ts");
        assert!(highlight.step(rows.len(), true));
        assert_eq!(rows[highlight.index].name(), "src/calendar.ts");
        highlight.reset();
        assert!(!highlight.step(0, false));
        assert!(!highlight.step(0, true));
    }

    #[test]
    fn only_the_last_committed_mention_is_replaced() {
        assert_eq!(
            replace_mention("检查 @old.rs\n再看 ＠说", "src/说明 文件.md").as_deref(),
            Some("检查 @old.rs\n再看 @src/说明 文件.md ")
        );
        assert_eq!(replace_mention("@", "lib.rs").as_deref(), Some("@lib.rs "));
        assert_eq!(replace_mention("mail@example.org", "lib.rs"), None);
        assert_eq!(replace_mention("mail＠example.org", "lib.rs"), None);
        assert_eq!(replace_mention("@old.rs next", "lib.rs"), None);
    }

    #[test]
    fn preedit_moved_caret_and_selection_never_accept_a_completion() {
        let text = "检查 @文件 后文";
        let end = text.len();
        let mid = "检查 @文件".len();
        assert!(!can_complete(true, end..end, end));
        assert!(!can_complete(false, 0..0, end));
        assert!(!can_complete(false, 0..end, end));
        assert!(can_complete(false, end..end, end));
        assert!(!can_complete_mention(true, text, mid..mid));
        assert!(!can_complete_mention(false, text, 0..mid));
        assert!(!can_complete_mention(false, text, end..end));
        assert!(can_complete_mention(false, text, mid..mid));
    }

    #[test]
    fn keyboard_and_pointer_share_rows_but_stale_clicks_are_ignored() {
        let choices = Choices {
            rows: file_rows(
                "src",
                vec![
                    ("src/a.rs".into(), "repo".into()),
                    ("src/b.rs".into(), "repo".into()),
                ],
            ),
            ..Choices::default()
        };
        for accept in [Accept::Enter, Accept::Tab, Accept::Click(1, "src/b.rs")] {
            assert_eq!(choices.selection(1, accept).unwrap().name(), "src/b.rs");
        }
        assert_eq!(
            choices
                .selection(1, Accept::Click(0, "src/a.rs"))
                .unwrap()
                .name(),
            "src/a.rs"
        );
        assert!(choices.selection(1, Accept::Click(0, "old.rs")).is_none());
        assert!(choices.selection(0, Accept::Click(2, "src/a.rs")).is_none());
    }

    #[test]
    fn non_live_slash_query_only_triggers_at_leading_slash() {
        assert_eq!(slash_query_for_mode("/", false), Some(""));
        assert_eq!(slash_query_for_mode("  /clear", false), Some("clear"));
        assert_eq!(slash_query_for_mode("/review now", false), None);
        assert_eq!(slash_query_for_mode("保留这段 /clear", false), None);
        assert_eq!(slash_query_for_mode("keep this /clear", false), None);
    }

    #[test]
    fn bare_mention_wraps_to_the_last_file_and_search_still_offers_folders() {
        let files = super::super::project_files("habit-tracker")
            .iter()
            .map(|path| (path.to_string(), "habit-tracker".to_owned()))
            .collect::<Vec<_>>();
        let rows = preview_mention_rows("", None, files.clone());
        let mut highlight = Highlight::default();
        assert!(highlight.step(rows.len(), false));
        assert_eq!(rows[highlight.index].click_token(), "README.md");
        assert!(highlight.step(rows.len(), true));
        assert_eq!(rows[highlight.index].click_token(), "src/report.ts");
        let typed = preview_mention_rows("src", None, files);
        assert!(typed.iter().any(|row| row.click_token() == "src/"));
    }

    #[test]
    fn preview_folder_browse_lists_direct_children_and_scopes_filter() {
        let files = vec![
            ("src/lib.rs".into(), "repo".into()),
            ("src/panes/files.rs".into(), "repo".into()),
            ("src/panes/git/live.rs".into(), "repo".into()),
            ("docs/readme.md".into(), "repo".into()),
        ];
        let direct = preview_mention_rows("", Some("src"), files.clone());
        let direct_tokens: Vec<String> = direct.iter().map(Choice::click_token).collect();
        assert_eq!(direct_tokens, ["src/panes/", "src/lib.rs"]);

        let nested = preview_mention_rows("live", Some("src"), files.clone());
        let nested_tokens: Vec<String> = nested.iter().map(Choice::click_token).collect();
        assert_eq!(nested_tokens, ["src/panes/git/live.rs"]);

        assert!(preview_mention_rows("readme", Some("src"), files).is_empty());
    }

    #[test]
    fn live_slash_query_keeps_midline_detection_and_ignores_paths() {
        assert_eq!(slash_query_for_mode("/clear", true), Some("clear"));
        assert_eq!(slash_query_for_mode("保留这段 /clear", true), Some("clear"));
        assert_eq!(slash_query_for_mode("检查/sec", true), Some("sec"));
        assert_eq!(slash_query_for_mode("/review now", true), None);
        assert_eq!(slash_query_for_mode("src/main.rs", true), None);
    }
}
