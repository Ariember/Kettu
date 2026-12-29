mod cards;
pub(crate) use cards::subagent_summary;
mod changes;
pub(crate) use changes::working::WorkingDiff;
pub(crate) mod find;
pub(crate) mod images;
pub(crate) mod markdown;
pub(crate) use markdown::reply::Memory as ReplyMemory;
mod motion;
pub(crate) use markdown::command as reply_command;
mod plugin_actions;
pub(crate) mod quote;
mod selection;
mod sticky;
#[cfg(test)]
mod tests;
mod turn;
pub(crate) use turn::{
    render_edit_dots, render_starting_dots, render_thinking_dots, render_working_dots,
};
mod turn_usage;
pub(crate) use turn_usage::{format_came_at, format_full_time};
mod waiting;

use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::{HashMap, HashSet},
    ops::RangeInclusive,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use gpui::{
    AnyElement, AvailableSpace, Bounds, ClipboardItem, Context, DispatchPhase, FocusHandle,
    FollowMode, Hsla, InteractiveElement as _, IntoElement, KeyDownEvent, ListOffset, ListState,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels,
    StatefulInteractiveElement as _, Styled as _, canvas, div, fill, linear_color_stop,
    linear_gradient, list, point, prelude::FluentBuilder as _, px, size,
};

use crate::{Message, Pane, Workbench, settings::Settings, ui::col};

use self::{
    cards::{
        ToolViewOpts, collect_user_segments, format_tool_body, is_thought_title,
        render_assistant_footer, render_deck_message, render_jump_to_latest, render_marker_message,
        render_permission_message, render_review_message, render_tool_group_open_header,
        render_tool_group_summary, render_tool_message, render_turn_progress, render_user_message,
        summarize_tool_group, tool_has_expandable_body, tool_has_real_body, tool_selectable_texts,
    },
    markdown::{CachedMarkdown, MarkdownRenderCtx, render_markdown_doc_with_slots},
    selection::{SelectableId, SelectionState, SourceSegment, TextPoint},
};

pub(crate) fn transcript_tool_label(
    title: &str,
    info: Option<&crate::session::ToolInfo>,
    t: crate::ui::Theme,
) -> Option<(String, Option<String>)> {
    if is_thought_title(title) || info.is_some_and(|info| info.kind == "think") {
        return None;
    }
    let Some(info) = info else {
        return Some((title.to_owned(), None));
    };
    // Never derive exported text from tool output, including hook failure details.
    let meta = cards::described_tool(title, "", info, t);
    Some((
        meta.verb.to_string(),
        meta.target.map(|target| target.to_string()),
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CopiedTarget {
    Selection,
    Message(usize, usize),
    CodeBlock((usize, usize, usize)),
    ReplyCard(usize),
    GitCommit(usize, usize, usize),
    ToolBody(usize, usize),
    ToolSection(usize, usize, usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToolRowPlan {
    Standalone {
        expanded: bool,
        is_running_step: bool,
    },
    FoldedGroupSummary {
        run_start: usize,
        run_end: usize,
    },
    FoldedGroupHidden,
    UnfoldedGroupItem {
        run_start: usize,
        run_end: usize,
        show_header: bool,
        expanded: bool,
        is_running_step: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AutoExpandTools {
    None,
    Failed,
    All,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AutoExpandDepth {
    Groups,
    Details,
    Full,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ToolExpandPrefs {
    thinking_mode: usize,
    tools_mode: AutoExpandTools,
    depth: AutoExpandDepth,
    collapse_after_turn: bool,
}

impl ToolExpandPrefs {
    fn from_settings(settings: &Settings) -> Self {
        Self {
            thinking_mode: settings.thinking_mode,
            tools_mode: auto_expand_tools_mode(settings),
            depth: auto_expand_depth_mode(settings),
            collapse_after_turn: settings.collapse_after_turn,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ExpandPrefChanges {
    pub(super) tool_changed: bool,
    pub(super) code_changed: bool,
}

impl ExpandPrefChanges {
    pub(super) fn any(self) -> bool {
        self.tool_changed || self.code_changed
    }
}

fn auto_expand_tools_mode(settings: &Settings) -> AutoExpandTools {
    match settings.auto_expand_tools_mode {
        1 => AutoExpandTools::Failed,
        2 => AutoExpandTools::All,
        _ if settings.auto_expand_tools => AutoExpandTools::All,
        _ => AutoExpandTools::None,
    }
}

fn auto_expand_depth_mode(settings: &Settings) -> AutoExpandDepth {
    match settings.auto_expand_depth {
        0 => AutoExpandDepth::Groups,
        2 => AutoExpandDepth::Full,
        _ => AutoExpandDepth::Details,
    }
}

fn should_auto_expand_run(run: &[Message], settings: &Settings) -> bool {
    let mode = auto_expand_tools_mode(settings);
    if settings.thinking_mode != 1 && mode == AutoExpandTools::None {
        return false;
    }
    run.iter().any(|msg| {
        let Message::Tool {
            title, body, info, ..
        } = msg
        else {
            return false;
        };
        if is_thought_title(title) {
            settings.thinking_mode == 1 && tool_has_real_body(body)
        } else {
            mode == AutoExpandTools::All
                || (mode == AutoExpandTools::Failed
                    && cards::tool_is_failed(title, body, info.as_deref(), false))
        }
    })
}

// The list still visits zero-height rows inside a collapsed group. Reuse the
// current run in either layout direction, only for this list's render pass.
#[derive(Default)]
struct ToolRows {
    turn: OnceCell<Option<usize>>,
    group: Cell<Option<(usize, usize, bool)>>,
}

impl ToolRows {
    fn active(&self, messages: &[Message], running: bool, ix: usize) -> bool {
        self.turn
            .get_or_init(|| active_turn_start(messages, running))
            .is_some_and(|start| ix >= start)
    }
}

#[derive(Default)]
struct SessionTrack {
    reveal: Option<usize>,
    expanded_prompts: HashSet<usize>,
    closing: Option<motion::Closing>,
    subagent_highlight: Option<(String, gpui::Task<()>)>,
    activity: turn::Activity,
    secondary_selection: Option<Rc<RefCell<SelectionState>>>,
    handler_bound: bool,
    width_q: i32,
    prose_bits: u32,
    ui_bits: u32,
    last_len: usize,
    was_running: bool,
    was_waiting: bool,
    was_failed: bool,
    unseen_ended: bool,
    tool_expand_prefs: Option<ToolExpandPrefs>,
    code_expand_pref: Option<bool>,
    docs: Vec<Option<CachedMarkdown>>,
    changes_by_reply: HashMap<usize, Vec<crate::session::FileChange>>,
}

#[derive(Default)]
pub(crate) struct ThreadState {
    images: HashMap<usize, images::ThreadImages>,
    image_token: u32,
    user_edits: cards::UserEdits,
    waiting: waiting::Painted,
    sticky: sticky::Header,
    changes: changes::Changes,
    pub(crate) find: find::ThreadFind,
    sessions: Vec<SessionTrack>,
    selection: Rc<RefCell<SelectionState>>,
    focus_handle: Option<FocusHandle>,
    last_active: Option<usize>,
    entrance: Option<motion::Entrance>,
    pub(crate) code_wrap: HashSet<(usize, usize, usize)>,
    pub(super) code_fold_overrides: HashMap<(usize, usize, usize), bool>,
    pub(crate) mermaid_source: HashSet<(usize, usize, usize)>,
    pub(super) mermaid_revision: u64,
    pub(super) live_streamed_msgs: HashSet<(usize, usize)>,
    pub(super) tool_show_all: HashMap<(usize, usize), bool>,
    pub(super) manual_tools: HashMap<(usize, usize), bool>,
    pub(super) open_groups: HashMap<(usize, usize), bool>,
    pub(super) jump_hovered: bool,
    jump_focus: Option<FocusHandle>,
    pub(super) stage_hovered: bool,
    pub(super) deck_hovered: Option<usize>,
    artifact_menu: Option<cards::artifact::Menu>,
    copied: Option<(CopiedTarget, u64)>,
    copy_seq: u64,
    quote_mark_seq: u64,
    plugin_menu: Option<plugin_actions::ThreadPluginMenu>,
    turn_usage_popover: Option<turn_usage::TurnUsagePopover>,
}

pub(crate) fn turn_changes(before_reply: &[Message]) -> Vec<crate::session::FileChange> {
    let start = before_reply
        .iter()
        .rposition(|m| matches!(m, Message::User(_)))
        .map_or(0, |ix| ix + 1);
    let mut files: Vec<crate::session::FileChange> = Vec::new();
    let mut positions: HashMap<&str, usize> = HashMap::new();
    for step in &before_reply[start..] {
        let Message::Tool {
            info: Some(info), ..
        } = step
        else {
            continue;
        };
        if info.status != "completed" {
            continue;
        }
        for file in &info.changes {
            if let Some(&pos) = positions.get(file.path.as_str()) {
                let current = &mut files[pos];
                current.additions = current.additions.saturating_add(file.additions);
                current.deletions = current.deletions.saturating_add(file.deletions);
                if !file.preview.is_empty() {
                    if !current.preview.is_empty() {
                        current.preview.push('\n');
                    }
                    current.preview.push_str(&file.preview);
                }
            } else {
                positions.insert(&file.path, files.len());
                files.push(file.clone());
            }
        }
    }
    files
}

impl ThreadState {
    #[cfg(feature = "visual-tests")]
    pub(crate) fn visible_link(&self, url: &str) -> Option<gpui::Point<Pixels>> {
        let state = self.selection.borrow();
        state.painted.iter().find_map(|segment| {
            let span = segment.links.iter().find(|link| link.url.as_ref() == url)?;
            let p = segment.layout.position_for_index(span.range.start)? + point(px(2.), px(6.));
            (state.viewport_bounds.contains(&p) && state.hit_link_at(p).as_deref() == Some(url))
                .then_some(p)
        })
    }

    pub(crate) fn request_reveal(&mut self, session_ix: usize, msg_ix: usize) {
        if self.sessions.len() <= session_ix {
            self.sessions
                .resize_with(session_ix + 1, SessionTrack::default);
        }
        self.sessions[session_ix].reveal = Some(msg_ix);
        if self.find.is_open_for(session_ix) {
            self.find.select_message(msg_ix);
        }
    }

    pub(crate) fn changed(&mut self, session_ix: usize, from: usize, prepended: usize) {
        if self.sessions.len() <= session_ix {
            self.sessions
                .resize_with(session_ix + 1, SessionTrack::default);
        }
        self.find.on_messages_changed(session_ix, from, prepended);
        if let Some(images) = self.images.get_mut(&session_ix) {
            images.changed(from, prepended);
        }
        let track = &mut self.sessions[session_ix];

        if let Some(closing) = &mut track.closing {
            closing.changed(from, prepended);
        }
        self.changes.changed(session_ix, from, prepended);
        // A page can complete a turn whose first tool used to be off the loaded page.
        track.changes_by_reply.retain(|&reply, _| reply < from);
        if prepended > 0 {
            track.activity.prepend(from, prepended);
            if !track.expanded_prompts.is_empty() {
                track.expanded_prompts = std::mem::take(&mut track.expanded_prompts)
                    .into_iter()
                    .map(|ix| if ix >= from { ix + prepended } else { ix })
                    .collect();
            }
            if let Some(index) = &mut track.reveal
                && *index >= from
            {
                *index += prepended;
            }
            if !track.docs.is_empty() {
                let at = from.min(track.docs.len());
                track
                    .docs
                    .splice(at..at, std::iter::repeat_with(|| None).take(prepended));
            }
            if track.last_len > 0 {
                track.last_len += prepended;
            }

            if !self.code_wrap.is_empty() {
                self.code_wrap = std::mem::take(&mut self.code_wrap)
                    .into_iter()
                    .map(|(s, m, c)| {
                        if s == session_ix && m >= from {
                            (s, m + prepended, c)
                        } else {
                            (s, m, c)
                        }
                    })
                    .collect();
            }

            if !self.code_fold_overrides.is_empty() {
                self.code_fold_overrides = std::mem::take(&mut self.code_fold_overrides)
                    .into_iter()
                    .map(|((s, m, c), folded)| {
                        if s == session_ix && m >= from {
                            ((s, m + prepended, c), folded)
                        } else {
                            ((s, m, c), folded)
                        }
                    })
                    .collect();
            }

            if !self.mermaid_source.is_empty() {
                self.mermaid_source = std::mem::take(&mut self.mermaid_source)
                    .into_iter()
                    .map(|(s, m, c)| {
                        if s == session_ix && m >= from {
                            (s, m + prepended, c)
                        } else {
                            (s, m, c)
                        }
                    })
                    .collect();
            }

            if !self.live_streamed_msgs.is_empty() {
                self.live_streamed_msgs = std::mem::take(&mut self.live_streamed_msgs)
                    .into_iter()
                    .map(|(s, m)| {
                        if s == session_ix && m >= from {
                            (s, m + prepended)
                        } else {
                            (s, m)
                        }
                    })
                    .collect();
            }

            if !self.tool_show_all.is_empty() {
                self.tool_show_all = std::mem::take(&mut self.tool_show_all)
                    .into_iter()
                    .map(|((s, m), all)| {
                        if s == session_ix && m >= from {
                            ((s, m + prepended), all)
                        } else {
                            ((s, m), all)
                        }
                    })
                    .collect();
            }

            if !self.manual_tools.is_empty() {
                self.manual_tools = std::mem::take(&mut self.manual_tools)
                    .into_iter()
                    .map(|((s, m), open)| {
                        if s == session_ix && m >= from {
                            ((s, m + prepended), open)
                        } else {
                            ((s, m), open)
                        }
                    })
                    .collect();
            }

            if !self.open_groups.is_empty() {
                self.open_groups = std::mem::take(&mut self.open_groups)
                    .into_iter()
                    .map(|((s, m), open)| {
                        if s == session_ix && m >= from {
                            ((s, m + prepended), open)
                        } else {
                            ((s, m), open)
                        }
                    })
                    .collect();
            }

            if let Some((target, _)) = &mut self.copied {
                match target {
                    CopiedTarget::Message(s, m)
                    | CopiedTarget::GitCommit(s, m, _)
                    | CopiedTarget::ToolBody(s, m)
                        if *s == session_ix && *m >= from =>
                    {
                        *m += prepended;
                    }
                    CopiedTarget::CodeBlock((s, m, _)) if *s == session_ix && *m >= from => {
                        *m += prepended;
                    }
                    _ => {}
                }
            }

            if self.last_active == Some(session_ix) {
                if let Some(m) = &mut self.deck_hovered
                    && *m >= from
                {
                    *m += prepended;
                }
                self.selection.borrow_mut().shift_from(from, prepended);
            }
            return;
        }

        // The first changed message can reuse parsed blocks. Its next render
        // compares the actual text, including replacements of equal length.
        if track.docs.len() > from + 1 {
            track.docs.truncate(from + 1);
        }
        track.expanded_prompts.retain(|&ix| ix < from);
        self.code_wrap
            .retain(|&(s, m, _)| s != session_ix || m <= from);
        self.code_fold_overrides
            .retain(|&(s, m, _), _| s != session_ix || m <= from);
        self.mermaid_source
            .retain(|&(s, m, _)| s != session_ix || m <= from);
        self.live_streamed_msgs
            .retain(|&(s, m)| s != session_ix || m <= from);
        self.tool_show_all
            .retain(|&(s, m), _| s != session_ix || m <= from);
        self.manual_tools
            .retain(|&(s, m), _| s != session_ix || m <= from);
        self.open_groups
            .retain(|&(s, m), _| s != session_ix || m <= from);
    }

    pub(super) fn mark_live_streamed_msg(&mut self, session_ix: usize, msg_ix: usize) {
        self.live_streamed_msgs.insert((session_ix, msg_ix));
    }

    pub(super) fn is_live_streamed_msg(&self, session_ix: usize, msg_ix: usize) -> bool {
        self.live_streamed_msgs.contains(&(session_ix, msg_ix))
    }

    pub(super) fn sync_expand_prefs(
        &mut self,
        session_ix: usize,
        messages: &mut [Message],
        running: bool,
        waiting: bool,
        settings: &Settings,
        list: Option<&ListState>,
    ) -> ExpandPrefChanges {
        let cur_tool = ToolExpandPrefs::from_settings(settings);
        let cur_code = settings.expand_long_code_blocks;
        let prev_tool = self
            .sessions
            .get(session_ix)
            .and_then(|tr| tr.tool_expand_prefs);
        let prev_code = self
            .sessions
            .get(session_ix)
            .and_then(|tr| tr.code_expand_pref);
        let tool_changed = prev_tool.is_some_and(|p| p != cur_tool);
        let code_changed = prev_code.is_some_and(|p| p != cur_code);

        if tool_changed {
            self.manual_tools.retain(|&(s, _), _| s != session_ix);
            self.open_groups.retain(|&(s, _), _| s != session_ix);
            self.tool_show_all.retain(|&(s, _), _| s != session_ix);
            for m in messages.iter_mut() {
                if let Message::Tool { expanded, .. } = m {
                    *expanded = false;
                }
            }
        }

        if code_changed {
            self.code_fold_overrides
                .retain(|&(s, _, _), _| s != session_ix);
            let active_stream_ix =
                (running && !waiting && matches!(messages.last(), Some(Message::Assistant(_))))
                    .then(|| messages.len() - 1);
            self.live_streamed_msgs
                .retain(|&(s, m)| s != session_ix || active_stream_ix == Some(m));
        }

        if let Some(list) = list
            && (tool_changed || code_changed)
            && !list.is_following_tail()
        {
            let top_ix = list.logical_scroll_top().item_ix;
            if top_ix < messages.len() {
                if tool_changed && is_groupable_tool(&messages[top_ix]) {
                    match self.resolve_tool_row(session_ix, messages, top_ix, running, settings) {
                        ToolRowPlan::FoldedGroupSummary { run_start, run_end } => {
                            anchor_list_before_collapse(list, run_start, run_end);
                        }
                        ToolRowPlan::FoldedGroupHidden => {
                            let (run_start, run_end) = tool_run(messages, top_ix);
                            anchor_list_before_collapse(list, run_start, run_end);
                        }
                        ToolRowPlan::UnfoldedGroupItem { .. } | ToolRowPlan::Standalone { .. } => {
                            anchor_list_before_collapse(list, top_ix, top_ix);
                        }
                    }
                } else if code_changed
                    && prev_code == Some(true)
                    && !cur_code
                    && matches!(messages[top_ix], Message::Assistant(_))
                {
                    anchor_list_before_collapse(list, top_ix, top_ix);
                }
            }
        }

        if self.sessions.len() <= session_ix {
            self.sessions
                .resize_with(session_ix + 1, SessionTrack::default);
        }
        self.sessions[session_ix].tool_expand_prefs = Some(cur_tool);
        self.sessions[session_ix].code_expand_pref = Some(cur_code);

        ExpandPrefChanges {
            tool_changed,
            code_changed,
        }
    }

    pub(super) fn effective_tool_show_all(
        &self,
        session_ix: usize,
        msg_ix: usize,
        messages: &[Message],
        running: bool,
        settings: &Settings,
    ) -> bool {
        if let Some(&manual) = self.tool_show_all.get(&(session_ix, msg_ix)) {
            return manual;
        }
        let Some(Message::Tool {
            title, body, info, ..
        }) = messages.get(msg_ix)
        else {
            return false;
        };
        let depth = auto_expand_depth_mode(settings);
        if is_thought_title(title) {
            return settings.thinking_mode == 1 || depth == AutoExpandDepth::Full;
        }
        if depth != AutoExpandDepth::Full {
            return false;
        }
        let is_running_step = running && msg_ix + 1 == messages.len();
        match auto_expand_tools_mode(settings) {
            AutoExpandTools::All => true,
            AutoExpandTools::Failed => {
                cards::tool_is_failed(title, body, info.as_deref(), is_running_step)
            }
            AutoExpandTools::None => false,
        }
    }

    fn effective_tool_expanded(
        &self,
        session_ix: usize,
        msg_ix: usize,
        messages: &[Message],
        running: bool,
        settings: &Settings,
    ) -> bool {
        self.tool_expanded_in_pass(
            session_ix,
            msg_ix,
            messages,
            running,
            settings,
            &ToolRows::default(),
        )
    }

    fn tool_expanded_in_pass(
        &self,
        session_ix: usize,
        msg_ix: usize,
        messages: &[Message],
        running: bool,
        settings: &Settings,
        rows: &ToolRows,
    ) -> bool {
        let Some(Message::Tool {
            title,
            body,
            expanded,
            info,
        }) = messages.get(msg_ix)
        else {
            return false;
        };
        if info.as_deref().is_some_and(|i| i.review.is_some()) {
            return false;
        }
        let is_live_tail = running && msg_ix + 1 == messages.len();
        if !tool_has_expandable_body(title, body, info.as_deref(), is_live_tail) {
            return false;
        }
        if let Some(&manual) = self.manual_tools.get(&(session_ix, msg_ix)) {
            return manual;
        }
        if *expanded {
            return true;
        }
        let in_active_turn = rows.active(messages, running, msg_ix);

        if is_thought_title(title) {
            match settings.thinking_mode {
                0 => is_live_tail,
                1 => !settings.collapse_after_turn || in_active_turn,
                _ => false,
            }
        } else {
            let mode = auto_expand_tools_mode(settings);
            let depth = auto_expand_depth_mode(settings);
            if mode == AutoExpandTools::None || depth == AutoExpandDepth::Groups {
                return false;
            }
            if settings.collapse_after_turn && !in_active_turn {
                return false;
            }
            match mode {
                AutoExpandTools::All => true,
                AutoExpandTools::Failed => {
                    cards::tool_is_failed(title, body, info.as_deref(), is_live_tail)
                }
                AutoExpandTools::None => false,
            }
        }
    }

    fn animate_tool_toggle(
        &mut self,
        session_ix: usize,
        session: &crate::Session,
        range: RangeInclusive<usize>,
        opening: bool,
        settings: &Settings,
        t: crate::ui::Theme,
    ) {
        let Some(track) = self.sessions.get_mut(session_ix) else {
            return;
        };
        motion::Closing::finish(&mut track.closing, &session.list);
        let (first, last) = range.into_inner();
        self.entrance = (opening && !t.reduce_motion).then(|| motion::Entrance::tools(first, last));
        if opening || t.reduce_motion {
            return;
        }
        let rows = ToolRows::default();
        let closing = motion::Closing::capture(
            &session.list,
            first,
            last,
            cards::ToolMetrics::new(t.ui_scale()),
            |ix| {
                self.resolve_tool_row_in_pass(
                    session_ix,
                    &session.messages,
                    ix,
                    session.running,
                    settings,
                    &rows,
                )
            },
        );
        self.sessions[session_ix].closing = closing;
    }

    fn resolve_tool_row(
        &self,
        session_ix: usize,
        messages: &[Message],
        msg_ix: usize,
        running: bool,
        settings: &Settings,
    ) -> ToolRowPlan {
        self.resolve_tool_row_in_pass(
            session_ix,
            messages,
            msg_ix,
            running,
            settings,
            &ToolRows::default(),
        )
    }

    fn resolve_tool_row_in_pass(
        &self,
        session_ix: usize,
        messages: &[Message],
        msg_ix: usize,
        running: bool,
        settings: &Settings,
        rows: &ToolRows,
    ) -> ToolRowPlan {
        let is_running_step = running && msg_ix + 1 == messages.len();
        let expanded =
            || self.tool_expanded_in_pass(session_ix, msg_ix, messages, running, settings, rows);
        let standalone = || ToolRowPlan::Standalone {
            expanded: expanded(),
            is_running_step,
        };
        if !messages.get(msg_ix).is_some_and(is_groupable_tool) {
            return standalone();
        }

        let (run_start, run_end, group_open) = if let Some((start, end, open)) = rows.group.get()
            && (start..=end).contains(&msg_ix)
        {
            (start, end, open)
        } else {
            let (start, end) = tool_run(messages, msg_ix);
            if start == end {
                return standalone();
            }
            let group = (
                start,
                end,
                self.tool_group_open(
                    session_ix,
                    messages,
                    start,
                    end,
                    rows.active(messages, running, start),
                    settings,
                ),
            );
            rows.group.set(Some(group));
            group
        };

        if group_open {
            ToolRowPlan::UnfoldedGroupItem {
                run_start,
                run_end,
                show_header: msg_ix == run_start,
                expanded: expanded(),
                is_running_step,
            }
        } else if msg_ix == run_start {
            ToolRowPlan::FoldedGroupSummary { run_start, run_end }
        } else {
            ToolRowPlan::FoldedGroupHidden
        }
    }

    fn tool_group_open(
        &self,
        session_ix: usize,
        messages: &[Message],
        run_start: usize,
        run_end: usize,
        active_turn: bool,
        settings: &Settings,
    ) -> bool {
        let manual = self.open_groups.get(&(session_ix, run_start)).copied();
        if manual == Some(true) {
            return true;
        }
        let pinned = |ix| {
            if let Some(&choice) = self.manual_tools.get(&(session_ix, ix)) {
                choice
            } else {
                matches!(
                    messages.get(ix),
                    Some(Message::Tool {
                        expanded: true,
                        title,
                        body,
                        info,
                    }) if tool_has_expandable_body(title, body, info.as_deref(), false)
                )
            }
        };
        (run_start..=run_end).any(pinned)
            || (manual.is_none()
                && (active_turn || !settings.collapse_after_turn)
                && should_auto_expand_run(&messages[run_start..=run_end], settings))
    }

    fn collect_range_segments(
        &self,
        session_ix: usize,
        messages: &[Message],
        running: bool,
        settings: &Settings,
        range: RangeInclusive<usize>,
    ) -> Vec<SourceSegment> {
        let mut catalog = Vec::new();
        if messages.is_empty() {
            return catalog;
        }
        let docs = self.sessions.get(session_ix).map(|tr| &tr.docs);
        let start = (*range.start()).min(messages.len() - 1);
        let end = (*range.end()).min(messages.len() - 1);
        if start > end {
            return catalog;
        }

        let tool_rows = ToolRows::default();
        for (msg_ix, msg) in messages.iter().enumerate().take(end + 1).skip(start) {
            match msg {
                Message::User(text) => {
                    collect_user_segments(text, msg_ix, &mut catalog);
                }
                Message::Assistant(raw) => {
                    if let Some(Some(doc)) = docs.and_then(|d| d.get(msg_ix))
                        && doc.source == *raw
                    {
                        doc.collect_segments(msg_ix, &mut catalog);
                    } else {
                        let mut temp = CachedMarkdown::default();
                        temp.sync(raw);
                        temp.collect_segments(msg_ix, &mut catalog);
                    }
                }
                Message::Tool {
                    title, body, info, ..
                } => {
                    if info.as_deref().is_some_and(|i| i.review.is_some()) {
                        continue;
                    }
                    let plan = self.resolve_tool_row_in_pass(
                        session_ix, messages, msg_ix, running, settings, &tool_rows,
                    );
                    let (is_open, is_running_step) = match plan {
                        ToolRowPlan::Standalone {
                            expanded,
                            is_running_step,
                        }
                        | ToolRowPlan::UnfoldedGroupItem {
                            expanded,
                            is_running_step,
                            ..
                        } => (expanded, is_running_step),
                        _ => (false, false),
                    };
                    if is_open
                        && tool_has_expandable_body(title, body, info.as_deref(), is_running_step)
                    {
                        for (seg_ix, raw_text) in
                            tool_selectable_texts(title, body, info.as_deref(), is_running_step)
                                .into_iter()
                                .enumerate()
                        {
                            if !raw_text.is_empty() {
                                catalog.push(SourceSegment {
                                    node: SelectableId { msg_ix, seg_ix },
                                    raw_text,
                                    pad_bytes: Arc::from([]),
                                });
                            }
                        }
                    }
                }
                Message::Permission {
                    detail,
                    approved: None,
                    ..
                } => {
                    let (formatted, _) = format_tool_body(detail);
                    if !formatted.is_empty() {
                        catalog.push(SourceSegment {
                            node: SelectableId { msg_ix, seg_ix: 0 },
                            raw_text: formatted.into(),
                            pad_bytes: Arc::from([]),
                        });
                    }
                }
                _ => {}
            }
        }
        catalog
    }

    pub(crate) fn scroll_to_bottom(&mut self, list: &ListState, mode: FollowMode) {
        list.set_follow_mode(mode);
        list.scroll_to_end();
        if let Some(active) = self.last_active
            && let Some(track) = self.sessions.get_mut(active)
        {
            track.unseen_ended = false;
        }
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn painted_in_thread(&self, title: &str) -> bool {
        let state = self.selection.borrow();
        state.painted.iter().any(|item| {
            item.raw_text.contains(title)
                && item.bounds.top() < state.viewport_bounds.bottom()
                && item.bounds.bottom() > state.viewport_bounds.top()
        })
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn selected_text_visible(&self) -> bool {
        self.selection.borrow().has_selection()
    }

    pub(crate) fn clear_selection(&mut self) {
        self.selection.borrow_mut().clear();
        if self
            .copied
            .is_some_and(|(target, _)| target == CopiedTarget::Selection)
        {
            self.copied = None;
        }
    }

    fn mark_quoted(&mut self, range: (TextPoint, TextPoint), cx: &mut Context<Workbench>) {
        self.quote_mark_seq = self.quote_mark_seq.wrapping_add(1);
        let seq = self.quote_mark_seq;
        self.selection.borrow_mut().quoted_mark = Some(range);
        cx.notify();

        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.thread.quote_mark_seq == seq {
                    this.thread.selection.borrow_mut().quoted_mark = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn anchor_finished_turn_runs(
        &self,
        session_ix: usize,
        messages: &[Message],
        from: usize,
        settings: &Settings,
        list: &ListState,
    ) {
        if list.is_following_tail() || from >= messages.len() {
            return;
        }
        let tool_rows = ToolRows::default();
        let mut ix = from;
        while ix < messages.len() {
            if let ToolRowPlan::FoldedGroupSummary { run_start, run_end } =
                self.resolve_tool_row_in_pass(session_ix, messages, ix, false, settings, &tool_rows)
            {
                if anchor_list_before_collapse(list, run_start, run_end) {
                    return;
                }
                ix = run_end + 1;
            } else {
                ix += 1;
            }
        }
    }

    pub(super) fn mark_copied(&mut self, target: CopiedTarget, cx: &mut Context<Workbench>) {
        self.copy_seq = self.copy_seq.wrapping_add(1);
        let seq = self.copy_seq;
        self.copied = Some((target, seq));
        cx.notify();

        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1800))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.thread.copied.is_some_and(|(_, s)| s == seq) {
                    this.thread.copied = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

fn is_review_tool(msg: &Message) -> bool {
    matches!(
        msg,
        Message::Tool {
            info: Some(info),
            ..
        } if info.review.as_ref().is_some_and(|review| !review.is_memory_step())
    )
}

fn is_groupable_tool(msg: &Message) -> bool {
    match msg {
        Message::Tool {
            info: Some(info), ..
        } => {
            !is_review_tool(msg)
                && info.drawing_placeholder().is_none()
                && (!info.generated_images || info.images.is_empty())
        }
        // The adapter projects history dividers as untyped tool cards.
        Message::Tool { title, .. } => title != "Plan" && !title.starts_with("Compaction ("),
        _ => false,
    }
}

fn tool_run(messages: &[Message], msg_ix: usize) -> (usize, usize) {
    let mut run_start = msg_ix;
    while run_start > 0 && is_groupable_tool(&messages[run_start - 1]) {
        run_start -= 1;
    }
    let mut run_end = msg_ix;
    while run_end + 1 < messages.len() && is_groupable_tool(&messages[run_end + 1]) {
        run_end += 1;
    }
    (run_start, run_end)
}

// A turn end is attached to its last reply or originating prompt, even if tools
// or a steered message follow it. A newer turn without metadata still supersedes it.
fn latest_cancelled_message(
    host: &crate::host::Host,
    session: usize,
    messages: &[Message],
) -> Option<usize> {
    let (index, _) = messages
        .iter()
        .enumerate()
        .rev()
        .find(|(ix, msg)| match msg {
            Message::User(_) => !host
                .message_turn_meta(session, *ix)
                .is_some_and(|m| m.sent.steered),
            Message::Assistant(text) => !text.trim().is_empty(),
            _ => false,
        })?;
    let end = host.message_turn_meta(session, index)?.turn_end.as_ref()?;
    (end.stop_reason == "cancelled").then_some(index)
}

fn active_turn_start(messages: &[Message], running: bool) -> Option<usize> {
    if !running || messages.is_empty() {
        return None;
    }
    let last_boundary = messages.iter().rposition(|m| {
        matches!(
            m,
            Message::User(_)
                | Message::Marker {
                    round_break: true,
                    ..
                }
        )
    });
    Some(last_boundary.map_or(0, |ix| ix + 1))
}

fn assistant_closes_turn(
    messages: &[Message],
    msg_ix: usize,
    running: bool,
    waiting: bool,
) -> bool {
    let Some(Message::Assistant(raw)) = messages.get(msg_ix) else {
        return false;
    };
    if raw.trim().is_empty() {
        return false;
    }
    for next in &messages[(msg_ix + 1)..] {
        match next {
            Message::User(_)
            | Message::Marker {
                round_break: true, ..
            } => return true,
            Message::Assistant(other) if !other.trim().is_empty() => return false,
            _ => {}
        }
    }
    !running && !waiting
}

fn assistant_owns_turn_changes(
    messages: &[Message],
    msg_ix: usize,
    running: bool,
    waiting: bool,
) -> bool {
    if !assistant_closes_turn(messages, msg_ix, running, waiting) {
        return false;
    }
    for (ix, next) in messages.iter().enumerate().skip(msg_ix + 1) {
        if matches!(next, Message::User(_)) {
            break;
        }
        if assistant_closes_turn(messages, ix, running, waiting) {
            return false;
        }
    }
    true
}

fn turn_reply_text(messages: &[Message], closing_msg_ix: usize) -> String {
    if closing_msg_ix >= messages.len() {
        return String::new();
    }
    let start = messages[..=closing_msg_ix]
        .iter()
        .rposition(|m| {
            matches!(
                m,
                Message::User(_)
                    | Message::Marker {
                        round_break: true,
                        ..
                    }
            )
        })
        .map_or(0, |ix| ix + 1);
    let mut out = String::new();
    for msg in &messages[start..=closing_msg_ix] {
        if let Message::Assistant(raw) = msg {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                if !out.is_empty() {
                    out.push_str("\n\n");
                }
                out.push_str(trimmed);
            }
        }
    }
    out
}

fn turn_changes_end(messages: &[Message], closing_msg_ix: usize) -> usize {
    if closing_msg_ix >= messages.len() {
        return messages.len();
    }
    messages[(closing_msg_ix + 1)..]
        .iter()
        .position(|m| {
            matches!(
                m,
                Message::User(_)
                    | Message::Marker {
                        round_break: true,
                        ..
                    }
            )
        })
        .map_or(messages.len(), |rel| closing_msg_ix + 1 + rel)
}

fn sync_list_count(list: &ListState, msg_count: usize) {
    let list_count = list.item_count();
    if list_count < msg_count {
        list.splice(list_count..list_count, msg_count - list_count);
    } else if list_count > msg_count {
        list.splice(msg_count..list_count, 0);
    }
}

fn anchor_list_before_collapse(list: &ListState, start_ix: usize, end_ix: usize) -> bool {
    if list.is_following_tail() {
        return false;
    }
    let top = list.logical_scroll_top();
    if top.item_ix >= start_ix
        && top.item_ix <= end_ix
        && (top.item_ix > start_ix || top.offset_in_item > px(0.0))
    {
        list.scroll_to(ListOffset {
            item_ix: start_ix,
            offset_in_item: px(0.0),
        });
        true
    } else {
        false
    }
}

fn reveal_adjustment(offset: Pixels, header: Pixels) -> Option<Pixels> {
    // The difference between two fractional layout positions can be a
    // fraction below zero even when both paint on the same pixel.
    let offset = offset.round();
    (offset >= px(0.) && offset < header).then_some(offset - header)
}

fn adjust_find_occurrence_scroll(
    list: &ListState,
    selection: &Rc<RefCell<SelectionState>>,
    item_ix: usize,
    occurrence: usize,
    words: &[String],
) -> Option<bool> {
    let viewport = list.viewport_bounds();
    if viewport.size.height <= px(0.) {
        return None;
    }
    let (top, bottom) = selection
        .borrow()
        .find_occurrence_vertical_bounds(item_ix, occurrence, words)?;
    let safe_top = viewport.top() + px(68.);
    let safe_bottom = viewport.bottom() - px(48.);
    if top < safe_top || bottom > safe_bottom {
        let target_y = viewport.top() + (viewport.size.height * 0.34).max(px(72.));
        list.scroll_by(top - target_y);
        return Some(true);
    }
    Some(false)
}

fn sticky_offset(remaining: Option<Pixels>, height: Pixels) -> Option<Pixels> {
    // Off-screen rows need not be measured just to position the header.
    let available = remaining.unwrap_or(height);
    (available > px(0.)).then_some((available - height).min(px(0.)))
}

fn is_list_scrolled_up(list: &ListState) -> bool {
    let max_y = list.max_offset_for_scrollbar().y;
    if max_y <= px(2.0) {
        return false;
    }
    if list.is_following_tail() {
        return false;
    }
    let count = list.item_count();
    if list.logical_scroll_top().item_ix >= count {
        return false;
    }
    let cur_y = -list.scroll_px_offset_for_scrollbar().y;
    (max_y - cur_y) > px(12.0)
}

pub(crate) const SCROLLBAR_GUTTER: f32 = 10.;
const THREAD_END_PADDING: f32 = 56.;

fn message_gap(prev: &Message, prev_expanded: bool, cur: &Message, cur_expanded: bool) -> Pixels {
    // Messages reserve their action row even when its buttons are hidden.
    // Leave more space before a new turn than before its reply.
    if matches!(cur, Message::User(_)) {
        return px(16.);
    }
    if matches!(prev, Message::User(_)) {
        return px(8.);
    }
    if is_review_tool(prev) || is_review_tool(cur) {
        return px(14.0);
    }
    match (prev, cur) {
        (Message::Tool { .. }, Message::Tool { .. }) if !prev_expanded && !cur_expanded => px(4.0),
        (Message::Tool { .. }, Message::Tool { .. }) => px(8.0),
        (Message::Assistant(_), Message::Tool { .. }) if !cur_expanded => px(6.),
        (Message::Tool { .. }, Message::Assistant(_)) if !prev_expanded => px(6.),
        _ => px(14.0),
    }
}

impl Workbench {
    #[cfg(feature = "visual-tests")]
    pub(crate) fn skipped_blocks(&self, id: usize) -> usize {
        self.thread
            .sessions
            .get(id)
            .and_then(|track| track.docs.last())
            .and_then(Option::as_ref)
            .map_or(0, CachedMarkdown::skipped_blocks)
    }

    pub(crate) fn render_thread(
        &mut self,
        session_ix: usize,
        width: f32,
        window: &gpui::Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.prepare_thread_images(session_ix, cx);
        let content_width = width.max(160.0);
        let t = self.theme;
        let focused = self.active == session_ix;
        if focused {
            self.thread.waiting.clear();
        }
        let switched = focused && self.thread.last_active != Some(session_ix);
        if switched {
            self.thread.last_active = Some(session_ix);
            self.thread.entrance = Some(motion::Entrance::Session(None));
            self.thread.clear_selection();
            self.thread.selection.borrow_mut().quoted_mark = None;
            self.thread.quote_mark_seq = self.thread.quote_mark_seq.wrapping_add(1);
            self.thread.jump_hovered = false;
            self.thread.deck_hovered = None;
            self.thread.artifact_menu = None;
            self.thread.find.clear_if_not_session(session_ix);
        }

        let pref_changes = if let Some(session) = self.sessions.get_mut(session_ix) {
            let list_state = session.list.clone();
            let running = session.running;
            let waiting = session.waiting;
            let changes = self.thread.sync_expand_prefs(
                session_ix,
                &mut session.messages,
                running,
                waiting,
                &self.settings,
                Some(&list_state),
            );
            if running && !waiting && matches!(session.messages.last(), Some(Message::Assistant(_)))
            {
                self.thread
                    .mark_live_streamed_msg(session_ix, session.messages.len() - 1);
            }
            changes
        } else {
            return div().size_full().min_h_0().into_any_element();
        };
        let prefs_changed = pref_changes.any();

        let Some(session) = self.sessions.get(session_ix) else {
            return div().size_full().min_h_0().into_any_element();
        };

        let msg_count = session.messages.len();
        let phase = self.thread.sessions[session_ix]
            .activity
            .phase(session_ix, session, cx);
        let running = session.running;
        let waiting = session.waiting;
        let archived = session.archived;
        let failed = session.host_info.status == Some(crate::host::live::Status::Failed);
        if focused {
            self.thread.selection.borrow_mut().clamp_len(msg_count);
        }

        if msg_count == 0 {
            if focused {
                let mut sel = self.thread.selection.borrow_mut();
                sel.begin_frame();
                sel.find_marks = None;
            }
            if phase == Some(turn::Phase::Starting) {
                let agent_name = crate::terminal_live::reply::session_agent_label(self, session_ix);
                let preparing_worktree = session.is_preparing_worktree();
                return turn::render_session_starting(
                    session_ix,
                    session.agent,
                    agent_name,
                    preparing_worktree,
                    content_width,
                    t,
                );
            }
            return div()
                .size_full()
                .min_h_0()
                .when_some(phase, |d, phase| {
                    d.flex().flex_col().justify_end().pb(px(28.0)).child(
                        div().w(px(content_width)).max_w_full().mx_auto().child(
                            render_turn_progress(
                                phase,
                                false,
                                waiting.then(|| self.waiting_label(session_ix)),
                                t,
                                &session.host_info,
                            ),
                        ),
                    )
                })
                .into_any_element();
        }

        let list_state = session.list.clone();
        let find_reveal = if focused {
            if self.thread.find.is_open_for(session_ix) {
                let raw_query = self.thread.find.input_value(cx);
                self.thread.find.sync(session_ix, session, &raw_query);
            }
            self.thread.selection.borrow_mut().find_marks =
                self.thread.find.build_find_marks(session_ix, t);
            self.thread.find.take_pending_scroll_reveal(session_ix)
        } else {
            None
        };
        let tail_is_user = matches!(session.messages.last(), Some(Message::User(_)));
        let finished_turn_start = self
            .thread
            .sessions
            .get(session_ix)
            .filter(|tr| tr.was_running && !running)
            .and_then(|_| {
                session
                    .messages
                    .iter()
                    .rposition(|m| matches!(m, Message::User(_)))
                    .map(|ix| ix + 1)
                    .or(Some(0))
            });

        // A form may be taller than the viewport. Show its question on first
        // arrival, preserving explicit jumps and readers who scrolled away.
        let reveal = self
            .thread
            .sessions
            .get_mut(session_ix)
            .and_then(|track| track.reveal.take())
            .filter(|&ix| ix < msg_count)
            .or_else(|| {
                find_reveal
                    .as_ref()
                    .map(|r| r.msg_ix)
                    .filter(|&ix| ix < msg_count)
            })
            .or_else(|| {
                let previous = self.thread.sessions.get(session_ix);
                if !waiting
                    || self.live.is_none()
                    || previous.is_some_and(|track| {
                        track.was_waiting || (track.last_len > 0 && !list_state.is_following_tail())
                    })
                {
                    return None;
                }
                self.host.as_ref()?.first_pending_form(session_ix)
            });
        let mut reserve_header = None;
        if let Some(ix) = reveal
            && !is_review_tool(&session.messages[ix])
            && let Message::Tool {
                title, body, info, ..
            } = &session.messages[ix]
        {
            let grouped = !matches!(
                self.thread.resolve_tool_row(
                    session_ix,
                    &session.messages,
                    ix,
                    running,
                    &self.settings
                ),
                ToolRowPlan::Standalone { .. }
            );
            let (start, end) = if grouped {
                tool_run(&session.messages, ix)
            } else {
                (ix, ix)
            };
            if grouped {
                self.thread.open_groups.insert((session_ix, start), true);
                if ix > start {
                    reserve_header = Some(ix);
                }
            }
            if tool_has_expandable_body(
                title,
                body,
                info.as_deref(),
                running && ix + 1 == session.messages.len(),
            ) {
                self.thread.manual_tools.insert((session_ix, ix), true);
            }
            if end < list_state.item_count() {
                list_state.remeasure_items(start..end + 1);
            }
        }
        let mut unfolded_for_find = false;
        if let Some(ix) = reveal
            && matches!(session.messages[ix], Message::User(_))
            && self.thread.sessions[session_ix].expanded_prompts.insert(ix)
        {
            unfolded_for_find = true;
            if ix < list_state.item_count() {
                list_state.remeasure_items(ix..ix + 1);
            }
        }
        if let Some(fr) = find_reveal.as_ref()
            && fr.msg_ix < msg_count
        {
            let ix = fr.msg_ix;
            match &session.messages[ix] {
                Message::Tool { body, .. } => {
                    if tool_has_real_body(body) {
                        let prev_open = self.thread.manual_tools.insert((session_ix, ix), true);
                        let prev_all = self.thread.tool_show_all.insert((session_ix, ix), true);
                        if prev_open != Some(true) || prev_all != Some(true) {
                            unfolded_for_find = true;
                        }
                        if ix < list_state.item_count() {
                            list_state.remeasure_items(ix..ix + 1);
                        }
                    }
                }
                Message::Assistant(raw_md) => {
                    if self.thread.sessions.len() <= session_ix {
                        self.thread
                            .sessions
                            .resize_with(session_ix + 1, SessionTrack::default);
                    }
                    let docs = &mut self.thread.sessions[session_ix].docs;
                    if docs.len() <= ix {
                        docs.resize_with(ix + 1, || None);
                    }
                    let doc = docs[ix].get_or_insert_with(CachedMarkdown::default);
                    doc.sync(raw_md);
                    let code_indices = doc.folded_code_indices_matching(&fr.words);
                    let mermaid_indices = doc.mermaid_code_indices_matching(&fr.words);
                    let mut changed_for_find = false;
                    for code_ix in code_indices {
                        if self
                            .thread
                            .code_fold_overrides
                            .insert((session_ix, ix, code_ix), false)
                            != Some(false)
                        {
                            unfolded_for_find = true;
                            changed_for_find = true;
                        }
                    }
                    for code_ix in mermaid_indices {
                        if self.thread.mermaid_source.insert((session_ix, ix, code_ix)) {
                            self.thread.mermaid_revision =
                                self.thread.mermaid_revision.wrapping_add(1);
                            unfolded_for_find = true;
                            changed_for_find = true;
                        }
                    }
                    if changed_for_find && ix < list_state.item_count() {
                        list_state.remeasure_items(ix..ix + 1);
                    }
                }
                _ => {}
            }
        }

        if self.thread.sessions.len() <= session_ix {
            self.thread
                .sessions
                .resize_with(session_ix + 1, SessionTrack::default);
        }
        let track = &mut self.thread.sessions[session_ix];
        if let Some(Message::Subagent { session_id }) =
            reveal.and_then(|ix| session.messages.get(ix))
        {
            let timer = cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(1600))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(track) = this.thread.sessions.get_mut(session_ix) {
                        track.subagent_highlight = None;
                        cx.notify();
                    }
                });
            });
            track.subagent_highlight = Some((session_id.clone(), timer));
        }
        if !focused {
            track
                .secondary_selection
                .get_or_insert_with(Default::default)
                .borrow_mut()
                .begin_frame();
        }

        if !track.handler_bound {
            track.handler_bound = true;
            // Session::new starts in Tail mode; avoid resetting an already
            // paused scroll anchor when attaching the scroll handler.
            if self.settings.follow_mode() == FollowMode::Normal {
                list_state.set_follow_mode(FollowMode::Normal);
            }
            let weak = cx.entity().downgrade();
            list_state.set_scroll_handler(move |_, _, app| {
                let weak = weak.clone();
                app.defer(move |app| {
                    let _ = weak.update(app, |this, cx| this.redraw_chat(cx));
                });
            });
        }

        sync_list_count(&list_state, msg_count);

        if track.docs.len() > msg_count {
            track.docs.truncate(msg_count);
        }

        let width_q = (content_width * 2.0).round() as i32;
        let prose_bits = t.prose.to_bits();
        let ui_bits = t.ui.to_bits();
        let metrics_changed = prefs_changed
            || (track.width_q != 0
                && (track.width_q != width_q
                    || track.prose_bits != prose_bits
                    || track.ui_bits != ui_bits));
        track.width_q = width_q;
        track.prose_bits = prose_bits;
        track.ui_bits = ui_bits;
        if metrics_changed {
            list_state.remeasure();
        }

        let old_len = track.last_len;
        let user_sent = msg_count > old_len && old_len > 0 && tail_is_user;
        let status_changed = track.was_running != running || track.was_waiting != waiting;
        let closing = motion::Closing::frame(
            &mut track.closing,
            &list_state,
            !focused
                || switched
                || t.reduce_motion
                || metrics_changed
                || status_changed
                || reveal.is_some(),
            cx.background_executor().now(),
            window,
        );

        let mut anchor_finished_from = None;
        if !metrics_changed {
            if let Some(ts) = finished_turn_start
                && ts < msg_count
            {
                anchor_finished_from = Some(ts);
            } else {
                if old_len > 0 && old_len != msg_count {
                    let prev_last = old_len - 1;
                    if prev_last < msg_count {
                        list_state.remeasure_items(prev_last..(prev_last + 1));
                    }
                }
                if status_changed || old_len != msg_count {
                    list_state.remeasure_items((msg_count - 1)..msg_count);
                }
            }
        }
        track.last_len = msg_count;

        if let Some(ts) = anchor_finished_from {
            self.thread.anchor_finished_turn_runs(
                session_ix,
                &session.messages,
                ts,
                &self.settings,
                &list_state,
            );
            list_state.remeasure_items(ts..msg_count);
        }

        if user_sent {
            if focused {
                self.thread.clear_selection();
            }
            list_state.set_follow_mode(self.settings.follow_mode());
            list_state.scroll_to_end();
            self.thread.sessions[session_ix].unseen_ended = false;
        }

        let tool_header = px(cards::ToolMetrics::new(t.ui_scale()).header);
        // Initial tail following and any newly loaded rows must be bound first.
        if let Some(item_ix) = reveal {
            list_state.pause_following_tail();
            if let Some(fr) = find_reveal.filter(|r| r.msg_ix == item_ix) {
                let already_visible = !unfolded_for_find
                    && adjust_find_occurrence_scroll(
                        &list_state,
                        &self.thread.selection,
                        item_ix,
                        fr.occurrence,
                        &fr.words,
                    )
                    .is_some();
                if !already_visible {
                    list_state.scroll_to(ListOffset {
                        item_ix,
                        offset_in_item: px(0.),
                    });
                    let list = list_state.clone();
                    let selection = self.thread.selection.clone();
                    let owner = cx.entity_id();
                    let words = fr.words;
                    let occurrence = fr.occurrence;
                    window.on_next_frame(move |window, cx| {
                        if adjust_find_occurrence_scroll(
                            &list, &selection, item_ix, occurrence, &words,
                        ) == Some(true)
                        {
                            cx.notify(owner);
                        } else if let Some(row) = list.bounds_for_item(item_ix)
                            && let Some(adjustment) = reveal_adjustment(
                                row.top() - list.viewport_bounds().top(),
                                tool_header,
                            )
                        {
                            list.scroll_by(adjustment);
                            cx.notify(owner);
                            let list2 = list.clone();
                            let selection2 = selection.clone();
                            let words2 = words.clone();
                            window.on_next_frame(move |_, cx| {
                                if adjust_find_occurrence_scroll(
                                    &list2,
                                    &selection2,
                                    item_ix,
                                    occurrence,
                                    &words2,
                                ) == Some(true)
                                {
                                    cx.notify(owner);
                                }
                            });
                        }
                    });
                }
            } else {
                list_state.scroll_to(ListOffset {
                    item_ix,
                    offset_in_item: px(0.),
                });
                if reserve_header == Some(item_ix) {
                    // Wait until the list has measured the preceding variable-height
                    // steps. Requesting autoscroll during prepaint would prepaint
                    // the same accessible rows twice in one frame.
                    let list = list_state.clone();
                    let owner = cx.entity_id();
                    window.on_next_frame(move |_, cx| {
                        if let Some(row) = list.bounds_for_item(item_ix)
                            && let Some(adjustment) = reveal_adjustment(
                                row.top() - list.viewport_bounds().top(),
                                tool_header,
                            )
                        {
                            list.scroll_by(adjustment);
                            cx.notify(owner);
                        }
                    });
                }
            }
        }

        // Hold the viewport steady while text is selected so streaming replies
        // do not pull the selection away underneath the user.
        if focused
            && self.thread.selection.borrow().has_selection()
            && list_state.is_following_tail()
        {
            list_state.pause_following_tail();
        }

        let scrolled_up = is_list_scrolled_up(&list_state);
        let track = &mut self.thread.sessions[session_ix];
        if !scrolled_up || phase.is_some() {
            track.unseen_ended = false;
        } else if track.was_running || track.was_waiting || (!track.was_failed && failed) {
            let cancelled = self.host.as_ref().is_some_and(|host| {
                latest_cancelled_message(host, session_ix, &session.messages).is_some()
            });
            track.unseen_ended = failed || !cancelled;
        }
        track.was_running = running;
        track.was_waiting = waiting;
        track.was_failed = failed;
        let unseen_ended = track.unseen_ended;

        // ListState is borrowed while it lays out each row. Take a snapshot
        // before entering the item processor.
        let viewport = (!window.is_a11y_active())
            .then(|| {
                (
                    list_state.viewport_bounds().size.height,
                    list_state.logical_scroll_top(),
                    list_state.is_following_tail(),
                )
            })
            .filter(|(height, _, _)| *height > px(0.));
        let tool_rows = ToolRows::default();
        let entrance = if focused {
            closing.or_else(|| {
                motion::Entrance::frame(
                    &mut self.thread.entrance,
                    t.reduce_motion,
                    &list_state,
                    cards::ToolMetrics::new(t.ui_scale()),
                    window,
                )
            })
        } else {
            None
        };
        let list_el = list(
            list_state.clone(),
            cx.processor(move |this, ix: usize, window, cx| -> AnyElement {
                let row = this.render_thread_row(
                    session_ix,
                    ix,
                    content_width,
                    viewport,
                    phase,
                    entrance,
                    &tool_rows,
                    window,
                    cx,
                );
                motion::Frame::reveal(entrance, motion::Part::Session, ix, row)
            }),
        )
        .size_full()
        .min_h_0();

        if !focused {
            return div()
                .relative()
                .size_full()
                .min_h_0()
                .overflow_hidden()
                .child(list_el)
                .child(build_scroll_fade_canvas(list_state, t.c("bg-app")))
                .into_any_element();
        }
        let sticky = self
            .thread
            .sticky
            .layer(session_ix, content_width, tool_header, cx);
        let focus_handle = self
            .thread
            .focus_handle
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        let interaction_layer =
            self.build_selection_interaction_canvas(session_ix, &list_state, &focus_handle, cx);
        let fade_layer = build_scroll_fade_canvas(list_state.clone(), t.c("bg-app"));

        let pointer_moved = self.thread.selection.borrow().pointer_moved;
        let stage_hovered = pointer_moved && self.thread.stage_hovered;
        let scrollbar = stage_hovered
            .then(|| crate::ui::scrollbar(("thread-scrollbar", session_ix as u64), &list_state, t));

        let selection_overlay = self.build_selection_overlay_canvas(session_ix, archived, cx);
        let jump = if scrolled_up {
            let focus = self
                .thread
                .jump_focus
                .get_or_insert_with(|| cx.focus_handle())
                .clone();
            let hovered = self.thread.jump_hovered
                || (focus.is_focused(window) && window.last_input_was_keyboard());
            Some(render_jump_to_latest(
                phase,
                unseen_ended,
                failed,
                hovered,
                focus,
                t,
                cx,
            ))
        } else {
            self.thread.jump_hovered = false;
            self.thread.jump_focus = None;
            None
        };

        // Keep the scrollbar in the reserved gutter at the pane edge. The
        // list also receives wheel events in the margins around the text.
        let content = div()
            .relative()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            // Paint interaction canvas first so child buttons stop propagation before it in Bubble phase.
            .child(interaction_layer)
            .child(list_el)
            .child(fade_layer)
            .child(sticky)
            .child(selection_overlay)
            .children(self.render_thread_plugin_menu(session_ix, cx))
            .children(self.render_turn_usage_popover(session_ix, cx))
            .children(jump);
        div()
            .id("kettu-thread-stage")
            .key_context("KettuThread")
            .track_focus(&focus_handle)
            .absolute()
            .top_0()
            .bottom_0()
            .left_0()
            .right(px(-SCROLLBAR_GUTTER))
            .pr(px(SCROLLBAR_GUTTER))
            .min_h_0()
            .overflow_hidden()
            .on_hover(cx.listener(|this, is_hovered, _, cx| {
                let next = this.thread.selection.borrow().pointer_moved && *is_hovered;
                if this.thread.stage_hovered != next {
                    this.thread.stage_hovered = next;
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _window, cx| {
                this.handle_thread_key_down(event, cx);
            }))
            .child(content)
            .when_some(scrollbar, |d, sb| d.child(sb))
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_thread_row(
        &mut self,
        session_ix: usize,
        msg_ix: usize,
        width: f32,
        viewport: Option<(Pixels, ListOffset, bool)>,
        phase: Option<turn::Phase>,
        entrance: Option<motion::Frame>,
        tool_rows: &ToolRows,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let assistant_links_md = if self.live.is_some() {
            self.sessions.get(session_ix).and_then(|s| {
                let is_last = msg_ix + 1 == s.messages.len();
                let streaming_tail = s.running && !s.waiting && is_last;
                if streaming_tail {
                    return None;
                }
                match s.messages.get(msg_ix) {
                    Some(Message::Assistant(raw_md)) if raw_md.contains("https://") => {
                        Some(raw_md.clone())
                    }
                    _ => None,
                }
            })
        } else {
            None
        };
        let plugin_link_cards = assistant_links_md.as_deref().and_then(|md| {
            let scope = session_ix.saturating_mul(100_000).saturating_add(msg_ix);
            self.render_market_contributions_reply_links(scope, md, cx)
        });
        let Some(session) = self.sessions.get(session_ix) else {
            return div().into_any_element();
        };
        let msg_count = session.messages.len();
        let Some(msg) = session.messages.get(msg_ix) else {
            return div().into_any_element();
        };

        let is_first = msg_ix == 0;
        let is_last = msg_ix + 1 == msg_count;
        let running = session.running;
        let waiting = session.waiting;
        let waiting_label = (is_last && waiting).then(|| self.waiting_label(session_ix));
        let agent_mark = session.agent;
        let project = session.project.as_str();
        let t = self.theme;
        let focused = self.active == session_ix;
        let deck_open = focused && self.pane == Some(Pane::Deck);

        let closing_group =
            entrance.is_some_and(|frame| frame.closing(motion::Part::GroupItem, msg_ix));
        let tool_plan = (matches!(msg, Message::Tool { .. }) && !is_review_tool(msg)).then(|| {
            self.thread.sessions[session_ix]
                .closing
                .as_ref()
                .and_then(|fold| fold.plan(msg_ix))
                .unwrap_or_else(|| {
                    self.thread.resolve_tool_row_in_pass(
                        session_ix,
                        &session.messages,
                        msg_ix,
                        running,
                        &self.settings,
                        tool_rows,
                    )
                })
        });

        if matches!(tool_plan, Some(ToolRowPlan::FoldedGroupHidden)) {
            if let Some(track) = self.thread.sessions.get_mut(session_ix)
                && let Some(slot) = track.docs.get_mut(msg_ix)
            {
                *slot = None;
            }
            if !is_last {
                return div().w_full().h(px(0.0)).into_any_element();
            }
            let mut tail_spacer = col().w(px(width)).max_w_full().min_w_0().mx_auto();
            if let Some(phase) = phase {
                tail_spacer = tail_spacer.child(render_turn_progress(
                    phase,
                    false,
                    waiting_label,
                    t,
                    &session.host_info,
                ));
            }
            return div()
                .w_full()
                .min_w_0()
                .child(tail_spacer.pb(px(THREAD_END_PADDING)))
                .into_any_element();
        }

        let cur_expanded = matches!(
            tool_plan,
            Some(
                ToolRowPlan::Standalone { expanded: true, .. }
                    | ToolRowPlan::UnfoldedGroupItem { expanded: true, .. }
            )
        );
        let prev_expanded = msg_ix > 0
            && self.thread.tool_expanded_in_pass(
                session_ix,
                msg_ix - 1,
                &session.messages,
                running,
                &self.settings,
                tool_rows,
            );
        let on_rail = matches!(
            tool_plan,
            Some(ToolRowPlan::UnfoldedGroupItem {
                show_header: false,
                ..
            })
        );
        let top_gap = if is_first || on_rail {
            px(0.0)
        } else {
            message_gap(
                &session.messages[msg_ix - 1],
                prev_expanded,
                msg,
                cur_expanded,
            )
        };

        let group_summary = match tool_plan {
            Some(
                ToolRowPlan::FoldedGroupSummary { run_start, run_end }
                | ToolRowPlan::UnfoldedGroupItem {
                    run_start,
                    run_end,
                    show_header: true,
                    ..
                },
            ) => Some((
                run_start,
                run_end,
                summarize_tool_group(&session.messages, run_start, run_end, running, t),
            )),
            _ => None,
        };

        let archived = session.archived;
        let closes_turn = assistant_closes_turn(&session.messages, msg_ix, running, waiting);
        let reply_text: Option<gpui::SharedString> = closes_turn
            .then(|| turn_reply_text(&session.messages, msg_ix))
            .filter(|text| !text.is_empty())
            .map(Into::into);
        let fork_anchor = if reply_text.is_some() {
            self.live_reply_anchor(session_ix, msg_ix)
                .filter(|anchor| !anchor.trim().is_empty())
        } else {
            None
        };
        let owns_changes =
            closes_turn && assistant_owns_turn_changes(&session.messages, msg_ix, running, waiting);
        let turn_end_ix = owns_changes.then(|| turn_changes_end(&session.messages, msg_ix));
        let review_ready = self.services_ready();
        let review_anchor = self
            .host
            .as_ref()
            .and_then(|host| host.message_anchor(session_ix, msg_ix));
        let is_streaming_tail =
            matches!(msg, Message::Assistant(_)) && running && !waiting && is_last;
        let reply_commands = if focused && matches!(msg, Message::Assistant(_)) {
            self.live_reply_command_context(session_ix, msg_ix, width, is_streaming_tail)
        } else {
            None
        };

        let copied_msg = self.thread.copied.map(|(target, _)| target)
            == Some(CopiedTarget::Message(session_ix, msg_ix));
        let turn_meta = self
            .host
            .as_ref()
            .and_then(|host| host.message_turn_meta(session_ix, msg_ix))
            .cloned();
        let turn_usage_open = self
            .thread
            .turn_usage_popover
            .as_ref()
            .is_some_and(|p| p.session_ix == session_ix && p.msg_ix == msg_ix);
        let turn_subscription = turn_meta
            .as_ref()
            .and_then(|m| m.turn_end.as_ref())
            .and_then(|e| e.usage.as_ref())
            .is_some_and(|u| {
                turn_usage::resolve_turn_subscription(
                    u,
                    &session.live.agent_id,
                    self.live_settings.agents_overview.as_ref(),
                )
            });
        let actions = (matches!(msg, Message::User(_)) || reply_text.is_some()).then(|| {
            motion::Actions::new(
                session_ix,
                msg_ix,
                copied_msg || turn_usage_open,
                t.reduce_motion,
                window,
                cx,
            )
        });
        let actions_opacity = actions.as_ref().map_or(0., |a| a.opacity);
        let user_plugin_actions = match msg {
            Message::User(text) => self.render_message_plugin_actions(
                "user",
                session_ix,
                msg_ix,
                focused,
                actions_opacity,
                || gpui::SharedString::from(text.clone()),
                cx,
            ),
            _ => Vec::new(),
        };
        let assistant_plugin_actions = match (msg, &reply_text) {
            (Message::Assistant(_), Some(reply_markdown)) => self.render_message_plugin_actions(
                "agent",
                session_ix,
                msg_ix,
                focused,
                actions_opacity,
                || reply_markdown.clone(),
                cx,
            ),
            _ => Vec::new(),
        };

        let fence_slots = matches!(msg, Message::Assistant(_))
            .then(|| markdown::CodeFenceSlots::from_workbench(self));
        let tool_slots = matches!(msg, Message::Tool { .. })
            .then(|| cards::ToolCardSlots::from_workbench(self, session_ix, msg_ix));
        let child = match msg {
            Message::Subagent { session_id } => self
                .subagent_index(session_ix, session_id)
                .map(|index| &self.sessions[index]),
            _ => None,
        };
        let thread = &mut self.thread;
        if thread.sessions.len() <= session_ix {
            thread
                .sessions
                .resize_with(session_ix + 1, SessionTrack::default);
        }
        let copied = thread.copied.map(|(target, _)| target);
        let deck_hovered = focused
            && thread.selection.borrow().pointer_moved
            && thread.deck_hovered == Some(msg_ix);
        // Nonfocused panes still measure and draw selectable Markdown. Keep
        // their hit rectangles out of the active selection and copy ranges.
        let selection = if focused {
            thread.selection.clone()
        } else {
            thread.sessions[session_ix]
                .secondary_selection
                .get_or_insert_with(Default::default)
                .clone()
        };
        let code_wrap = &thread.code_wrap;
        let code_fold_overrides = &thread.code_fold_overrides;
        let mermaid_source = &thread.mermaid_source;
        let mermaid_revision = thread.mermaid_revision;
        let live_streamed = thread.live_streamed_msgs.contains(&(session_ix, msg_ix));
        let show_all = thread.effective_tool_show_all(
            session_ix,
            msg_ix,
            &session.messages,
            running,
            &self.settings,
        );
        let track = &mut thread.sessions[session_ix];
        let docs = &mut track.docs;

        let card = cards::CardContext {
            artifacts: &self.live_artifacts,
            artifact_menu: thread.artifact_menu.as_ref(),
            images: thread.images.get(&session_ix),
            live_review: &self.live_review,
            review_anchor,
            review_ready,
            entrance,
            actions_opacity,
            actions_focus: actions.as_ref().map(|a| &a.focus),
            review: self
                .host
                .as_ref()
                .and_then(|host| host.review_card(session_ix, msg_ix)),
            focused,
            session_ix,
            msg_ix,
            width,
            t,
            copied,
            selection: &selection,
            settings: &self.settings,
        };
        let body: AnyElement = match msg {
            Message::User(text) => {
                if let Some(slot) = docs.get_mut(msg_ix) {
                    *slot = None;
                }
                let edit_mode = if session.archived || text.is_empty() {
                    cards::UserEditMode::Hidden
                } else if self.live.is_none() {
                    if self.host.is_some() {
                        cards::UserEditMode::HostCopyOnly
                    } else {
                        cards::UserEditMode::LocalFork
                    }
                } else if turn_meta.as_ref().is_some_and(|m| m.sent.steered) {
                    cards::UserEditMode::Steered
                } else if turn_meta.as_ref().is_some_and(|m| m.sent.no_edit) {
                    cards::UserEditMode::Hidden
                } else if !running
                    && !waiting
                    && turn_meta
                        .as_ref()
                        .and_then(|m| m.turn_end.as_ref())
                        .is_some_and(|end| end.stop_reason == "cancelled")
                    && self.host.as_ref().is_some_and(|host| {
                        latest_cancelled_message(host, session_ix, &session.messages)
                            == Some(msg_ix)
                    })
                {
                    cards::UserEditMode::Cancelled
                } else {
                    cards::UserEditMode::LiveRewind
                };
                let rewind_panel = self
                    .live
                    .is_some()
                    .then(|| {
                        self.live_rewind.render_message_panel(
                            crate::rewind_live::MessagePanelContext {
                                session_ix,
                                msg_ix,
                                session_key: session.live.session_key(),
                                anchor: review_anchor,
                                source: text,
                                width,
                                focused,
                                ready: review_ready,
                                t,
                            },
                            cx,
                        )
                    })
                    .flatten();
                render_user_message(
                    text,
                    turn_meta.as_ref(),
                    card,
                    &thread.user_edits,
                    track.expanded_prompts.contains(&msg_ix),
                    edit_mode,
                    rewind_panel,
                    user_plugin_actions,
                    window,
                    cx,
                )
                .into_any_element()
            }

            Message::Assistant(raw_md) => {
                if docs.len() <= msg_ix {
                    docs.resize_with(msg_ix + 1, || None);
                }
                let doc = docs[msg_ix].get_or_insert_with(CachedMarkdown::default);
                doc.sync(raw_md);

                let writing = is_last && phase == Some(turn::Phase::Writing);
                let viewport = viewport.filter(|_| {
                    !fence_slots
                        .as_ref()
                        .is_some_and(|slots| !slots.entries.is_empty())
                        && !reply_commands
                            .as_ref()
                            .is_some_and(|commands| !commands.blocks.is_empty())
                });
                let rctx = MarkdownRenderCtx {
                    card_revision: session.reply_cards.revision.get(),
                    mermaid_revision,
                    stage_width: width,
                    images: card.images.filter(|_| doc.has_images()),
                    session_ix,
                    msg_ix,
                    theme: t,
                    settings: &self.settings,
                    is_streaming_tail,
                    started_live: is_streaming_tail || live_streamed,
                    command_bars: reply_commands.is_some() && !doc.unclosed_fence,
                    tail_layout: viewport.map(|(height, _, _)| (px(width), height)),
                    scroll_offset: viewport.and_then(|(_, top, following)| {
                        if following || top.item_ix > msg_ix {
                            None
                        } else if top.item_ix == msg_ix {
                            Some(top.offset_in_item - if is_first { px(32.) } else { top_gap })
                        } else {
                            Some(px(0.))
                        }
                    }),
                    unclosed_fence: doc.unclosed_fence,
                    selection: selection.clone(),
                    code_wrap,
                    code_fold_overrides,
                    mermaid_source,
                    copied,
                };

                let md_view = render_markdown_doc_with_slots(
                    doc,
                    &rctx,
                    &mut markdown::reply::Place {
                        session,
                        anchor: review_anchor,
                        focused,
                        window,
                    },
                    reply_commands.as_ref(),
                    fence_slots.as_ref(),
                    cx,
                );
                let mut wrapper = col().w_full().min_w_0().child(md_view);
                if writing || (live_streamed && phase.is_none()) {
                    wrapper = wrapper.children(motion::writing_label(
                        session_ix,
                        msg_ix,
                        writing,
                        &session.host_info,
                        t,
                        window,
                        cx,
                    ));
                }
                if let Some(cards) = plugin_link_cards {
                    wrapper = wrapper.child(cards);
                }
                if let Some(reply_markdown) = reply_text {
                    let mut footer = col().w_full().min_w_0().pt(px(6.));
                    if let Some(change_end) = turn_end_ix {
                        let files = track
                            .changes_by_reply
                            .entry(msg_ix)
                            .or_insert_with(|| turn_changes(&session.messages[..change_end]));
                        if !files.is_empty() {
                            footer = footer.child(thread.changes.render(
                                card,
                                files,
                                session.workspace_folder(),
                                self.live.is_some(),
                                cx,
                            ));
                        }
                    }
                    if let Some(end_tag) = turn_meta
                        .as_ref()
                        .and_then(|m| m.turn_end.as_ref())
                        .and_then(|end| turn_usage::render_turn_end_tag(end, t))
                    {
                        footer = footer.child(end_tag);
                    }
                    let turn_meta_tail = turn_meta.as_ref().and_then(|m| {
                        turn_usage::render_footer_tail(
                            m,
                            session_ix,
                            msg_ix,
                            focused,
                            actions_opacity,
                            turn_usage_open,
                            turn_subscription,
                            self.settings.usage_token_unit,
                            self.settings.usage_turn_display,
                            t,
                            cx,
                        )
                    });
                    wrapper = wrapper.child(footer.child(render_assistant_footer(
                        reply_markdown,
                        archived,
                        fork_anchor,
                        card,
                        assistant_plugin_actions,
                        turn_meta_tail,
                        cx,
                    )));
                }
                wrapper.into_any_element()
            }

            Message::Tool {
                title, body, info, ..
            } => {
                if let Some(slot) = docs.get_mut(msg_ix) {
                    *slot = None;
                }
                if let Some(review) = info.as_deref().and_then(|i| i.review.as_ref())
                    && !review.is_memory_step()
                {
                    let resolved_agent = session
                        .live
                        .checked
                        .as_deref()
                        .map(|a| a.name.as_str())
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            self.live.as_ref().and_then(|live| {
                                live.agents()
                                    .iter()
                                    .find(|a| a.id == session.live.agent_id)
                                    .map(|a| a.name.as_str())
                                    .filter(|s| !s.is_empty())
                            })
                        })
                        .or_else(|| {
                            self.live_settings
                                .agents_overview
                                .as_ref()
                                .and_then(|overview| {
                                    overview
                                        .agents
                                        .iter()
                                        .find(|a| a.id == session.live.agent_id)
                                        .map(|a| a.name.as_str())
                                        .filter(|s| !s.is_empty())
                                })
                        });
                    let folder = session.workspace_folder().unwrap_or(project);
                    crate::settings::themes::protected(|| {
                        render_review_message(
                            title,
                            review,
                            (agent_mark, resolved_agent, folder),
                            card,
                            window,
                            cx,
                        )
                        .into_any_element()
                    })
                } else {
                    match tool_plan.unwrap_or(ToolRowPlan::Standalone {
                        expanded: false,
                        is_running_step: running && is_last,
                    }) {
                        ToolRowPlan::FoldedGroupSummary { .. } => {
                            let (rs, re, summary) = group_summary.expect("summary computed");
                            render_tool_group_summary(rs, re, summary, card, cx).into_any_element()
                        }
                        ToolRowPlan::UnfoldedGroupItem {
                            run_start,
                            run_end,
                            show_header,
                            expanded,
                            is_running_step,
                            ..
                        } => {
                            let item = render_tool_message(
                                title,
                                body,
                                ToolViewOpts {
                                    expanded,
                                    is_running_step,
                                    info: info.as_deref(),
                                    rail_end: msg_ix == run_end,
                                    on_rail: true,
                                    show_all,
                                },
                                cards::CardContext {
                                    focused: card.focused && !closing_group,
                                    ..card
                                },
                                tool_slots.as_ref(),
                                window,
                                cx,
                            );
                            let item = if closing_group && msg_ix == run_end {
                                col().w_full().min_w_0().child(item).child(
                                    cards::render_tool_group_close(
                                        run_start, run_end, false, t, cx,
                                    ),
                                )
                            } else {
                                item
                            };
                            let item = motion::Frame::reveal(
                                entrance,
                                motion::Part::GroupItem,
                                msg_ix,
                                item,
                            );
                            if show_header {
                                let (rs, re, summary) = group_summary.expect("summary computed");
                                col()
                                    .w_full()
                                    .min_w_0()
                                    .child(if closing_group {
                                        render_tool_group_summary(rs, re, summary, card, cx)
                                    } else {
                                        render_tool_group_open_header(rs, re, summary, card, cx)
                                    })
                                    .child(item)
                                    .into_any_element()
                            } else if msg_ix == run_end && !closing_group {
                                col()
                                    .w_full()
                                    .min_w_0()
                                    .child(item)
                                    .child(cards::render_tool_group_close(
                                        run_start, run_end, focused, t, cx,
                                    ))
                                    .into_any_element()
                            } else {
                                item
                            }
                        }
                        ToolRowPlan::Standalone {
                            expanded,
                            is_running_step,
                        } => render_tool_message(
                            title,
                            body,
                            ToolViewOpts {
                                expanded,
                                is_running_step,
                                info: info.as_deref(),
                                rail_end: false,
                                on_rail: false,
                                show_all,
                            },
                            card,
                            tool_slots.as_ref(),
                            window,
                            cx,
                        )
                        .into_any_element(),
                        ToolRowPlan::FoldedGroupHidden => div().into_any_element(),
                    }
                }
            }

            Message::Permission {
                title,
                detail,
                approved,
            } => {
                if let Some(slot) = docs.get_mut(msg_ix) {
                    *slot = None;
                }
                let row = crate::settings::themes::protected(|| {
                    render_permission_message(
                        title, detail, *approved, agent_mark, project, card, cx,
                    )
                    .when(crate::settings::themes::custom(), |row| {
                        row.font_family("Inter")
                    })
                });
                if focused && approved.is_none() {
                    thread.waiting.observe(row, session_ix, msg_ix, card.review)
                } else {
                    row.into_any_element()
                }
            }

            Message::Marker { text, .. } => {
                if let Some(slot) = docs.get_mut(msg_ix) {
                    *slot = None;
                }
                render_marker_message(text, msg_ix, t)
            }

            Message::Subagent { session_id } => {
                if let Some(slot) = docs.get_mut(msg_ix) {
                    *slot = None;
                }
                let highlighted = track
                    .subagent_highlight
                    .as_ref()
                    .is_some_and(|(id, _)| id == session_id);
                cards::render_subagent(session_id, child, highlighted, card, cx).into_any_element()
            }

            Message::Deck => {
                if let Some(slot) = docs.get_mut(msg_ix) {
                    *slot = None;
                }
                render_deck_message(msg_ix, width, deck_open, deck_hovered, t, cx)
                    .into_any_element()
            }
        };

        let body = match actions {
            Some(actions) => actions.area(body),
            None => body,
        };
        let mut row_box = col()
            .w(px(width))
            .max_w_full()
            .min_w_0()
            .mx_auto()
            .when(is_first, |d| d.pt(px(32.0)))
            .when(!is_first, |d| d.pt(top_gap))
            .child(body);

        if is_last {
            if let Some(phase) = phase.filter(|p| *p != turn::Phase::Writing) {
                row_box = row_box.child(render_turn_progress(
                    phase,
                    matches!(msg, Message::User(_)),
                    waiting_label,
                    t,
                    &session.host_info,
                ));
            }
            row_box = row_box.pb(px(THREAD_END_PADDING));
        }

        let row = div().w_full().min_w_0().child(row_box);
        if focused
            && !closing_group
            && let Some(ToolRowPlan::UnfoldedGroupItem {
                run_start, run_end, ..
            }) = tool_plan
        {
            return thread
                .sticky
                .observe(
                    row,
                    run_start..=run_end,
                    msg_ix,
                    cards::ToolMetrics::new(t.ui_scale()),
                    if is_first { px(32.) } else { top_gap },
                    if is_last {
                        px(THREAD_END_PADDING)
                    } else {
                        px(0.)
                    },
                )
                .into_any_element();
        }
        row.into_any_element()
    }

    /// Build the floating selection toolbar during prepaint (after `list_el`)
    /// so it anchors to this frame's exact post-scroll painted segments.
    fn build_selection_overlay_canvas(
        &self,
        session_ix: usize,
        archived: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let sel = self.thread.selection.clone();
        let render = cx.processor(move |this, max_width: Pixels, _, cx| {
            let copied = this
                .thread
                .copied
                .is_some_and(|(target, _)| target == CopiedTarget::Selection);
            let plugin_pills = this.render_selection_plugin_actions(session_ix, cx);
            cards::render_selection_toolbar(
                session_ix,
                archived,
                max_width,
                this.theme,
                copied,
                plugin_pills,
                cx,
            )
            .into_any_element()
        });
        canvas(
            move |viewport: Bounds<Pixels>, window, cx| -> Option<AnyElement> {
                if viewport.size.width <= px(10.0) || viewport.size.height <= px(10.0) {
                    return None;
                }
                let span = sel.borrow().pill_anchor_span()?;
                let max_width = (viewport.size.width - px(16.0)).max(px(80.0));
                let mut element = render(max_width, window, cx);
                let pill_size = element.layout_as_root(
                    size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
                    window,
                    cx,
                );
                let origin = cards::selection_pill_origin(span, pill_size, viewport);
                element.prepaint_at(origin, window, cx);
                Some(element)
            },
            |_, element, window, cx| {
                if let Some(mut element) = element {
                    element.paint(window, cx);
                }
            },
        )
        .absolute()
        .inset_0()
        .size_full()
        .into_any_element()
    }

    fn build_selection_interaction_canvas(
        &self,
        session_ix: usize,
        list_state: &ListState,
        focus_handle: &FocusHandle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let sel_prepaint = self.thread.selection.clone();
        let sel_paint = self.thread.selection.clone();
        let list_for_drag = list_state.clone();
        let focus = focus_handle.clone();
        let entity = cx.entity();

        canvas(
            move |bounds, _, _| {
                let mut sel = sel_prepaint.borrow_mut();
                sel.viewport_bounds = bounds;
                sel.begin_frame();
            },
            move |bounds: Bounds<Pixels>, _, window, _app| {
                // Mouse down (Bubble phase: runs only if no child button stopped propagation)
                {
                    let sel = sel_paint.clone();
                    let list = list_for_drag.clone();
                    let focus = focus.clone();
                    let entity = entity.clone();
                    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, app| {
                        if phase != DispatchPhase::Bubble
                            || event.button != MouseButton::Left
                            || entity.read(app).links.showing()
                        {
                            return;
                        }
                        if !bounds.contains(&event.position) {
                            let had = sel.borrow().has_selection();
                            if had {
                                entity.update(app, |this, cx| {
                                    this.thread.clear_selection();
                                    cx.notify();
                                });
                            }
                            return;
                        }

                        // A focusable descendant (for example a permission card)
                        // has already claimed the click during the bubble phase.
                        if !window.default_prevented() {
                            window.focus(&focus, app);
                        }

                        let mut state = sel.borrow_mut();
                        state.pointer = event.position;
                        state.down_point = Some(event.position);

                        if let Some(hit) = state.hit_point(event.position, false) {
                            match event.click_count {
                                2 => {
                                    state.select_word_at(hit);
                                    state.dragging = false;
                                }
                                c if c >= 3 => {
                                    state.select_segment_at(hit);
                                    state.dragging = false;
                                }
                                _ => {
                                    if event.modifiers.shift && state.anchor.is_some() {
                                        state.head = Some(hit);
                                    } else {
                                        state.anchor = Some(hit);
                                        state.head = Some(hit);
                                    }
                                    state.dragging = true;
                                }
                            }
                            let selected_now = state.has_selection();
                            drop(state);
                            if selected_now {
                                list.pause_following_tail();
                            }
                            entity.update(app, |_, cx| cx.notify());
                        } else if state.has_selection() {
                            drop(state);
                            entity.update(app, |this, cx| {
                                this.thread.clear_selection();
                                cx.notify();
                            });
                        }
                    });
                }

                // Mouse move (tracks pointer for link cursor + updates live drag selection)
                {
                    let sel = sel_paint.clone();
                    let list = list_for_drag.clone();
                    let entity = entity.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _window, app| {
                        if phase != DispatchPhase::Bubble || entity.read(app).links.showing() {
                            return;
                        }
                        let mut state = sel.borrow_mut();
                        let inside = bounds.contains(&event.position);
                        let woke_pointer = inside && !state.pointer_moved;
                        if woke_pointer {
                            state.pointer_moved = true;
                        }
                        state.pointer = event.position;
                        let hover_changed = state.update_hovered_link(event.position);

                        if !state.dragging {
                            if woke_pointer || hover_changed {
                                drop(state);
                                entity.update(app, |this, cx| {
                                    if woke_pointer {
                                        this.thread.stage_hovered = true;
                                    }
                                    cx.notify();
                                });
                            }
                            return;
                        }
                        if event.pressed_button != Some(MouseButton::Left) {
                            state.dragging = false;
                            drop(state);
                            entity.update(app, |_, cx| cx.notify());
                            return;
                        }

                        // Auto-scroll when dragging near viewport top or bottom
                        let edge = px(28.0);
                        if event.position.y < bounds.top() + edge {
                            list.pause_following_tail();
                            list.scroll_by(px(-18.0));
                        } else if event.position.y > bounds.bottom() - edge {
                            list.scroll_by(px(18.0));
                            list.pause_following_tail();
                        }

                        if let Some(hit) = state.hit_point(event.position, true)
                            && state.head != Some(hit)
                        {
                            state.head = Some(hit);
                            let selected_now = state.has_selection();
                            drop(state);
                            if selected_now {
                                list.pause_following_tail();
                            }
                            entity.update(app, |_, cx| cx.notify());
                        } else if woke_pointer {
                            drop(state);
                            entity.update(app, |this, cx| {
                                this.thread.stage_hovered = true;
                                cx.notify();
                            });
                        }
                    });
                }

                // Mouse up (finishes drag, or activates Markdown link on click)
                {
                    let sel = sel_paint.clone();
                    let entity = entity.clone();
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, window, app| {
                        if phase != DispatchPhase::Bubble
                            || event.button != MouseButton::Left
                            || entity.read(app).links.showing()
                        {
                            return;
                        }
                        let (was_dragging, is_click, clicked_link) = {
                            let mut state = sel.borrow_mut();
                            let was_dragging = state.dragging;
                            state.dragging = false;
                            let moved_far = state.down_point.is_some_and(|p| {
                                f32::from((event.position.x - p.x).abs()) > 4.0
                                    || f32::from((event.position.y - p.y).abs()) > 4.0
                            });
                            let start = state.down_point.take();
                            let is_click = was_dragging && !state.has_selection() && !moved_far;
                            // A release over a link must belong to a press on
                            // that link, never to a control that just vanished.
                            let link = if is_click && bounds.contains(&event.position) {
                                start.and_then(|p| state.hit_link_at(p)).filter(|url| {
                                    state.hit_link_at(event.position).as_ref() == Some(url)
                                })
                            } else {
                                None
                            };
                            (was_dragging, is_click, link)
                        };

                        if let Some(url) = clicked_link {
                            entity.update(app, |this, cx| {
                                this.request_thread_link(session_ix, &url, window, cx)
                            });
                        } else if was_dragging || !is_click {
                            entity.update(app, |_, cx| cx.notify());
                        }
                    });
                }
            },
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }

    fn handle_thread_key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let ks = &event.keystroke;
        if crate::keys::is_ime_preedit(ks) {
            return;
        }
        let mod_pressed = if cfg!(target_os = "macos") {
            ks.modifiers.platform
        } else {
            ks.modifiers.control || ks.modifiers.platform
        };
        let no_mods = !ks.modifiers.control
            && !ks.modifiers.platform
            && !ks.modifiers.alt
            && !ks.modifiers.shift;

        if mod_pressed && !ks.modifiers.alt && ks.key.eq_ignore_ascii_case("c") {
            if self.copy_thread_selection(cx) {
                cx.stop_propagation();
            }
            return;
        }

        if mod_pressed && !ks.modifiers.alt && ks.key.eq_ignore_ascii_case("a") {
            self.select_all_thread_text(cx);
            cx.stop_propagation();
            return;
        }

        match ks.key.as_str() {
            "escape" => {
                if self.thread.artifact_menu.take().is_some() {
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                if self.thread.turn_usage_popover.take().is_some() {
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                if self.thread.plugin_menu.take().is_some() {
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                if self.thread.selection.borrow().has_selection() {
                    self.thread.clear_selection();
                    cx.notify();
                    cx.stop_propagation();
                }
            }
            "pagedown" => {
                if let Some(s) = self.sessions.get(self.active) {
                    let h = s.list.viewport_bounds().size.height;
                    s.list.scroll_by((h * 0.85).max(px(120.0)));
                    cx.notify();
                }
            }
            "pageup" => {
                if let Some(s) = self.sessions.get(self.active) {
                    let h = s.list.viewport_bounds().size.height;
                    s.list.pause_following_tail();
                    s.list.scroll_by(-(h * 0.85).max(px(120.0)));
                    cx.notify();
                }
            }
            "down" if no_mods => {
                if let Some(s) = self.sessions.get(self.active) {
                    s.list.scroll_by(px(48.0));
                    cx.notify();
                }
            }
            "up" if no_mods => {
                if let Some(s) = self.sessions.get(self.active) {
                    s.list.pause_following_tail();
                    s.list.scroll_by(px(-48.0));
                    cx.notify();
                }
            }
            "end" if mod_pressed || no_mods => {
                self.jump_thread_to_bottom(cx);
            }
            "home" if mod_pressed || no_mods => {
                if let Some(s) = self.sessions.get(self.active)
                    && !s.messages.is_empty()
                {
                    s.reveal(0);
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    pub(super) fn anchor_before_collapse(&self, msg_ix: usize) {
        self.anchor_range_before_collapse(msg_ix, msg_ix);
    }

    pub(super) fn anchor_range_before_collapse(&self, start_ix: usize, end_ix: usize) {
        if let Some(session) = self.sessions.get(self.active) {
            anchor_list_before_collapse(&session.list, start_ix, end_ix);
        }
    }

    pub(super) fn remeasure_thread_item(&mut self, msg_ix: usize) {
        if let Some(session) = self.sessions.get(self.active)
            && msg_ix < session.list.item_count()
        {
            session.list.remeasure_items(msg_ix..(msg_ix + 1));
        }
    }

    pub(super) fn set_mermaid_source(
        &mut self,
        key: (usize, usize, usize),
        show_source: bool,
        cx: &mut Context<Self>,
    ) {
        let changed = if show_source {
            self.thread.mermaid_source.insert(key)
        } else {
            self.thread.mermaid_source.remove(&key)
        };
        if changed {
            self.thread.mermaid_revision = self.thread.mermaid_revision.wrapping_add(1);
            if let Some(session) = self.sessions.get(key.0)
                && key.1 < session.list.item_count()
            {
                session.list.remeasure_items(key.1..(key.1 + 1));
            }
            cx.notify();
        }
    }

    pub(super) fn toggle_mermaid_source(
        &mut self,
        key: (usize, usize, usize),
        cx: &mut Context<Self>,
    ) {
        let show_source = !self.thread.mermaid_source.contains(&key);
        self.set_mermaid_source(key, show_source, cx);
    }

    pub(super) fn toggle_code_block_folded(
        &mut self,
        key: (usize, usize, usize),
        cx: &mut Context<Self>,
    ) {
        let started_live = self.thread.is_live_streamed_msg(key.0, key.1);
        let cur_folded = markdown::code_block_is_folded(
            false,
            true,
            self.settings.expand_long_code_blocks,
            started_live,
            self.thread.code_fold_overrides.get(&key).copied(),
        );
        let next_folded = !cur_folded;
        if let Some(session) = self.sessions.get(key.0) {
            if next_folded {
                anchor_list_before_collapse(&session.list, key.1, key.1);
            }
            if key.1 < session.list.item_count() {
                session.list.remeasure_items(key.1..(key.1 + 1));
            }
        }
        self.thread.code_fold_overrides.insert(key, next_folded);
        cx.notify();
    }

    pub(super) fn toggle_tool_show_all(
        &mut self,
        session_ix: usize,
        msg_ix: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(cur) = self.sessions.get(session_ix).map(|s| {
            self.thread.effective_tool_show_all(
                session_ix,
                msg_ix,
                &s.messages,
                s.running,
                &self.settings,
            )
        }) else {
            return;
        };
        let next = !cur;
        if let Some(session) = self.sessions.get(session_ix) {
            if cur {
                anchor_list_before_collapse(&session.list, msg_ix, msg_ix);
            }
            if msg_ix < session.list.item_count() {
                session.list.remeasure_items(msg_ix..(msg_ix + 1));
            }
        }
        self.thread.tool_show_all.insert((session_ix, msg_ix), next);
        cx.notify();
    }

    pub(super) fn toggle_tool_expanded(
        &mut self,
        msg_ix: usize,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let session_ix = self.active;
        let Some(cur) = self.sessions.get(session_ix).map(|s| {
            self.thread.effective_tool_expanded(
                session_ix,
                msg_ix,
                &s.messages,
                s.running,
                &self.settings,
            )
        }) else {
            return;
        };
        window.focus(self.thread.focus_handle.as_ref().unwrap_or(&self.focus), cx);
        let next = !cur;
        if cur {
            self.anchor_before_collapse(msg_ix);
        }
        self.thread.animate_tool_toggle(
            session_ix,
            &self.sessions[session_ix],
            msg_ix..=msg_ix,
            next,
            &self.settings,
            self.theme,
        );
        if let Some(session) = self.sessions.get_mut(session_ix)
            && let Some(Message::Tool { expanded, info, .. }) = session.messages.get_mut(msg_ix)
        {
            if info.as_deref().is_some_and(|i| i.review.is_some()) {
                return;
            }
            *expanded = next;
            self.thread.manual_tools.insert((session_ix, msg_ix), next);
            if msg_ix < session.list.item_count() {
                session.list.remeasure_items(msg_ix..(msg_ix + 1));
            }
            cx.notify();
        }
    }

    pub(super) fn toggle_tool_group(
        &mut self,
        run_start: usize,
        run_end: usize,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let session_ix = self.active;
        let key = (session_ix, run_start);
        let Some(session) = self.sessions.get(session_ix) else {
            return;
        };
        // Use the displayed state: an individually pinned step can open the
        // group, and an obsolete header must not toggle an unrelated range.
        let collapsing = match self.thread.resolve_tool_row(
            session_ix,
            &session.messages,
            run_start,
            session.running,
            &self.settings,
        ) {
            ToolRowPlan::UnfoldedGroupItem {
                run_start: a,
                run_end: b,
                ..
            } if (a, b) == (run_start, run_end) => true,
            ToolRowPlan::FoldedGroupSummary {
                run_start: a,
                run_end: b,
            } if (a, b) == (run_start, run_end) => false,
            _ => return,
        };
        // The button being activated disappears when its group changes.
        // Keep keyboard events routed to the thread after either transition.
        window.focus(self.thread.focus_handle.as_ref().unwrap_or(&self.focus), cx);
        self.thread.animate_tool_toggle(
            session_ix,
            session,
            run_start..=run_end,
            !collapsing,
            &self.settings,
            self.theme,
        );
        if collapsing {
            self.anchor_range_before_collapse(run_start, run_end);
            // A later step can trigger auto-expansion after the user closed the run.
            self.thread.open_groups.insert(key, false);
            for ix in run_start..=run_end {
                self.thread.manual_tools.remove(&(session_ix, ix));
                if let Some(session) = self.sessions.get_mut(session_ix)
                    && let Some(Message::Tool { expanded, .. }) = session.messages.get_mut(ix)
                {
                    *expanded = false;
                }
            }
        } else {
            self.thread.open_groups.insert(key, true);
        }
        if let Some(session) = self.sessions.get(session_ix) {
            let count = session.list.item_count();
            if run_start < count {
                let top = session.list.logical_scroll_top();
                session
                    .list
                    .remeasure_items(run_start..(run_end + 1).min(count));
                if !collapsing {
                    // Expanding a long run while following the tail would scroll
                    // the header offscreen and jump straight to the last step.
                    session.list.scroll_to(if top.item_ix < run_start {
                        top
                    } else {
                        ListOffset {
                            item_ix: run_start,
                            offset_in_item: px(0.),
                        }
                    });
                }
            }
        }
        cx.notify();
    }

    pub(super) fn jump_thread_to_bottom(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.sessions.get(self.active) {
            self.thread
                .scroll_to_bottom(&session.list, self.settings.follow_mode());
            self.thread.jump_hovered = false;
            cx.notify();
        }
    }

    pub(super) fn quote_thread_selection(
        &mut self,
        session_ix: usize,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((start, end)) = self.thread.selection.borrow().ordered_range() else {
            return false;
        };
        let catalog = self.build_range_catalog(session_ix, start.node.msg_ix..=end.node.msg_ix);
        let selected = self
            .thread
            .selection
            .borrow()
            .extract_selected_text(&catalog);
        if selected.trim().is_empty() {
            return false;
        }
        let turn_number = self
            .sessions
            .get(session_ix)
            .and_then(|session| turn_number_for_message(&session.messages, start.node.msg_ix));
        let input = crate::composer::draft_quotes::DraftQuoteInput {
            text: selected,
            entry_id: None,
            start: Some(start.byte_ix),
            end: Some(end.byte_ix),
            turn_number,
        };
        if self.add_draft_quote(session_ix, input, window, cx) {
            self.thread.clear_selection();
            self.thread.mark_quoted((start, end), cx);
            true
        } else {
            false
        }
    }

    pub(super) fn quote_message_into_composer(
        &mut self,
        session_ix: usize,
        msg_ix: usize,
        passage: &str,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let turn_number = self
            .sessions
            .get(session_ix)
            .and_then(|session| turn_number_for_message(&session.messages, msg_ix));
        let input = crate::composer::draft_quotes::DraftQuoteInput {
            text: passage.to_owned(),
            entry_id: None,
            start: None,
            end: None,
            turn_number,
        };
        if self.add_draft_quote(session_ix, input, window, cx) {
            self.thread.clear_selection();
            true
        } else {
            false
        }
    }

    #[allow(dead_code)]
    pub(super) fn quote_into_composer(
        &mut self,
        session_ix: usize,
        passage: &str,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let input = crate::composer::draft_quotes::DraftQuoteInput::from_text(passage);
        if self.add_draft_quote(session_ix, input, window, cx) {
            self.thread.clear_selection();
            true
        } else {
            false
        }
    }

    pub(super) fn copy_thread_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((start, end)) = self.thread.selection.borrow().ordered_range() else {
            return false;
        };
        let catalog = self.build_range_catalog(self.active, start.node.msg_ix..=end.node.msg_ix);
        let selected = self
            .thread
            .selection
            .borrow()
            .extract_selected_text(&catalog);
        if selected.is_empty() {
            return false;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(selected));
        self.thread.mark_copied(CopiedTarget::Selection, cx);
        true
    }

    fn select_all_thread_text(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.sessions.get(self.active) else {
            return;
        };
        let msg_count = session.messages.len();
        if msg_count == 0 {
            return;
        }

        let mut first_seg = None;
        for ix in 0..msg_count {
            let segs = self.build_range_catalog(self.active, ix..=ix);
            if let Some(first) = segs.first().cloned() {
                first_seg = Some(first);
                break;
            }
        }

        let mut last_seg = None;
        for ix in (0..msg_count).rev() {
            let segs = self.build_range_catalog(self.active, ix..=ix);
            if let Some(last) = segs.last().cloned() {
                last_seg = Some(last);
                break;
            }
        }

        let (Some(first), Some(last)) = (first_seg, last_seg) else {
            return;
        };
        let mut sel = self.thread.selection.borrow_mut();
        sel.anchor = Some(TextPoint {
            node: first.node,
            byte_ix: 0,
        });
        sel.head = Some(TextPoint {
            node: last.node,
            byte_ix: last.raw_text.len(),
        });
        sel.dragging = false;
        drop(sel);
        if let Some(session) = self.sessions.get(self.active) {
            session.list.pause_following_tail();
        }
        cx.notify();
    }

    fn build_range_catalog(
        &self,
        session_ix: usize,
        range: RangeInclusive<usize>,
    ) -> Vec<SourceSegment> {
        let Some(session) = self.sessions.get(session_ix) else {
            return Vec::new();
        };
        self.thread.collect_range_segments(
            session_ix,
            &session.messages,
            session.running,
            &self.settings,
            range,
        )
    }
}

fn build_scroll_fade_canvas(list_state: ListState, bg_app: Hsla) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds: Bounds<Pixels>, _, window, _app| {
            let max_y = f32::from(list_state.max_offset_for_scrollbar().y);
            if max_y <= 2.0 {
                return;
            }
            let cur_y = f32::from(-list_state.scroll_px_offset_for_scrollbar().y).max(0.0);

            let top_alpha = (cur_y / 32.0).clamp(0.0, 1.0);
            if top_alpha > 0.01 {
                let top_rect = Bounds::new(bounds.origin, size(bounds.size.width, px(28.0)));
                window.paint_quad(fill(
                    top_rect,
                    linear_gradient(
                        180.0,
                        linear_color_stop(bg_app.opacity(top_alpha), 0.0),
                        linear_color_stop(bg_app.opacity(0.0), 1.0),
                    ),
                ));
            }

            let rem_y = (max_y - cur_y).max(0.0);
            let bot_alpha = if list_state.is_following_tail() && rem_y <= 8.0 {
                0.0
            } else {
                (rem_y / 32.0).clamp(0.0, 1.0)
            };
            if bot_alpha > 0.01 {
                let bot_origin = point(bounds.origin.x, bounds.bottom() - px(28.0));
                let bot_rect = Bounds::new(bot_origin, size(bounds.size.width, px(28.0)));
                window.paint_quad(fill(
                    bot_rect,
                    linear_gradient(
                        180.0,
                        linear_color_stop(bg_app.opacity(0.0), 0.0),
                        linear_color_stop(bg_app.opacity(bot_alpha), 1.0),
                    ),
                ));
            }
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

fn turn_number_for_message(messages: &[crate::Message], msg_ix: usize) -> Option<usize> {
    if messages.is_empty() {
        return None;
    }
    let end = msg_ix.min(messages.len() - 1);
    let turns = messages[..=end]
        .iter()
        .filter(|message| matches!(message, crate::Message::User(_)))
        .count();
    (turns >= 1).then_some(turns)
}
