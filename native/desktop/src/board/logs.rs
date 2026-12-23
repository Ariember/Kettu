use super::{
    model::{
        AnsiTone, CommandRunKind, Entry, LogLineLevel, RunState, ansi_runs, classify_log_line,
        format_byte_size, format_task_metric, now_unix_ms, title_for_command,
    },
    state::{bg_command_kind, bg_run_state},
    widgets::*,
};
use crate::{
    Workbench,
    board_live::{ScheduleMode, StopCapability, TaskStatus},
    ui::{Theme, col, icon, row},
};
use gpui::{
    AnyElement, ClipboardItem, Context, Div, Entity, FollowMode, FontWeight, HighlightStyle,
    KeyDownEvent, ListAlignment, ListState, StyledText, Subscription, Task, Window, div, list,
    prelude::*, px, uniform_list,
};
use gpui_component::{
    input::{Input, InputEvent, InputState},
    scroll::Scrollbar,
};
use std::{ops::Range, rc::Rc, sync::Arc};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Live,
    Failed,
}

impl Filter {
    fn includes(self, state: RunState) -> bool {
        match self {
            Self::All => true,
            Self::Live => state.live(),
            Self::Failed => state.failed(),
        }
    }
}

struct LogLine {
    number: usize,
    text: String,
    level: LogLineLevel,
    ansi: Vec<(Range<usize>, AnsiTone)>,
    hits: Vec<Range<usize>>,
}

#[derive(Default)]
struct Output {
    plain: String,
    total_lines: usize,
    issue_count: usize,
    lines: Vec<LogLine>,
    hits: Vec<(usize, usize)>,
}

impl Output {
    fn parse(text: &str, query: &str, issues: bool) -> Self {
        let mut out = Self::default();
        let needle = query.trim().to_ascii_lowercase();
        for (number, raw) in text.lines().enumerate() {
            out.total_lines += 1;
            let mut line = String::new();
            let mut ansi = Vec::new();
            for run in ansi_runs(raw) {
                let start = line.len();
                line.push_str(&run.text);
                if let Some(tone) = run.tone {
                    ansi.push((start..line.len(), tone));
                }
            }
            out.plain.push_str(&line);
            out.plain.push('\n');
            let level = classify_log_line(&line);
            if level != LogLineLevel::Normal {
                out.issue_count += 1;
            }
            if issues && level == LogLineLevel::Normal {
                continue;
            }
            let mut hits = Vec::new();
            if !needle.is_empty() {
                for (start, _) in line.to_ascii_lowercase().match_indices(&needle) {
                    out.hits.push((out.lines.len(), hits.len()));
                    hits.push(start..start + needle.len());
                }
            }
            out.lines.push(LogLine {
                number: number + 1,
                text: line,
                ansi,
                level,
                hits,
            });
        }
        if !text.ends_with('\n') {
            out.plain.pop();
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum LogTarget {
    Message(usize),
    Background(String),
}

#[derive(Clone, Debug)]
struct LogRun {
    target: LogTarget,
    command: String,
    output: Arc<str>,
    state: RunState,
    kind: CommandRunKind,
    started_at: u64,
    ended_at: Option<u64>,
    fire_at: Option<u64>,
    is_schedule: bool,
    is_background: bool,
    msg_ix: Option<usize>,
    task_id: Option<String>,
}

pub(super) struct LogView {
    selected: LogTarget,
    filter: Filter,
    runs: Option<Rc<Vec<LogRun>>>,
    list_open: bool,
    command_open: bool,
    input: Entity<InputState>,
    _subscription: Subscription,
    issues: bool,
    wrap: bool,
    list: ListState,
    source: Option<(Arc<str>, String, bool)>,
    pending: Option<Task<()>>,
    output: Output,
    hit: usize,
}

impl LogView {
    pub(super) fn is_watching_bg(&self, task_id: &str) -> bool {
        matches!(&self.selected, LogTarget::Background(id) if id == task_id)
    }

    pub(super) fn invalidate_runs(&mut self) {
        self.runs = None;
    }

    fn select(&mut self, target: LogTarget) {
        if self.selected != target {
            self.selected = target;
            self.command_open = false;
            self.source = None;
            self.hit = 0;
        }
    }

    fn refresh(&mut self, output: Arc<str>, cx: &mut Context<Workbench>) {
        let query = self.input.read(cx).value().to_string();
        let issues = self.issues;
        if self.source.as_ref().is_some_and(|(old, q, mode)| {
            Arc::ptr_eq(old, &output) && *q == query && *mode == issues
        }) {
            return;
        }
        let keep_anchor = self
            .source
            .as_ref()
            .is_some_and(|(_, q, mode)| *q == query && *mode == issues);
        self.source = Some((output.clone(), query.clone(), issues));
        let compute = cx
            .background_executor()
            .spawn(async move { Output::parse(&output, &query, issues) });
        self.pending = Some(cx.spawn(async move |weak, cx| {
            let parsed = compute.await;
            let _ = weak.update(cx, |this, cx| {
                if let Some(log) = this.board.logs.as_mut() {
                    log.pending = None;
                    log.hit = 0;
                    if keep_anchor {
                        let count = log.list.item_count();
                        let next = parsed.lines.len();
                        log.list
                            .splice(count.min(next)..count, next.saturating_sub(count));
                        log.list.remeasure_items(0..count.min(next));
                    } else {
                        log.list.reset(parsed.lines.len());
                    }
                    log.output = parsed;
                    log.reveal_hit();
                    cx.notify();
                }
            });
        }));
    }

    fn reveal_hit(&self) {
        if let Some(&(index, _)) = self.output.hits.get(self.hit) {
            self.list.pause_following_tail();
            self.list.scroll_to_reveal_item(index);
        }
    }

    fn step(&mut self, forward: bool) {
        let count = self.output.hits.len();
        if count == 0 {
            return;
        }
        self.hit = if forward {
            (self.hit + 1) % count
        } else {
            (self.hit + count - 1) % count
        };
        self.reveal_hit();
    }

    fn line(&self, ix: usize, t: Theme, font: &'static str, size: f32) -> AnyElement {
        let Some(line) = self.output.lines.get(ix) else {
            return div().into_any_element();
        };
        let fg = match line.level {
            LogLineLevel::Normal => t.c("text-secondary"),
            LogLineLevel::Warn => t.c("warning"),
            LogLineLevel::Error => t.c("code-danger"),
        };
        let mut spans = Vec::new();
        if line.hits.is_empty() {
            spans.extend(line.ansi.iter().map(|(range, tone)| {
                let color = match tone {
                    AnsiTone::Red => t.c("code-danger"),
                    AnsiTone::Green => t.c("code-success"),
                    AnsiTone::Yellow => t.c("warning"),
                    AnsiTone::Blue => t.c("info"),
                    AnsiTone::Dim => t.c("text-tertiary"),
                    AnsiTone::Bold => fg,
                };
                (
                    range.clone(),
                    HighlightStyle {
                        color: Some(color),
                        font_weight: (*tone == AnsiTone::Bold).then_some(FontWeight::BOLD),
                        ..Default::default()
                    },
                )
            }));
        } else {
            spans.extend(line.hits.iter().enumerate().map(|(n, range)| {
                let active = self.output.hits.get(self.hit) == Some(&(ix, n));
                let color = if active {
                    t.c("attention-dot").opacity(0.35)
                } else {
                    t.c("match")
                };
                (
                    range.clone(),
                    HighlightStyle {
                        background_color: Some(color),
                        ..Default::default()
                    },
                )
            }));
        }
        let text = StyledText::new(line.text.clone()).with_highlights(spans);
        let body = div().min_w_0().flex_1().text_color(fg).child(text);
        let body = if self.wrap {
            body.into_any_element()
        } else {
            body.id(("board-log-line", ix))
                .whitespace_nowrap()
                .overflow_x_scroll()
                .into_any_element()
        };
        row()
            .w_full()
            .min_h(px(size + 6.))
            .items_start()
            .px(px(7.))
            .gap(px(10.))
            .font_family(font)
            .text_size(px(size))
            .line_height(px(size + 6.))
            .child(
                div()
                    .w(px(34.))
                    .flex_none()
                    .text_right()
                    .text_color(t.c("text-tertiary"))
                    .child(line.number.to_string()),
            )
            .child(body)
            .into_any_element()
    }
}

impl Workbench {
    pub(super) fn open_board_logs(
        &mut self,
        item: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(selected) = self.board.items.get(item).map(|e| e.msg_ix) else {
            return;
        };
        self.open_board_log_target(LogTarget::Message(selected), window, cx);
    }

    pub(super) fn open_board_bg_logs(
        &mut self,
        task_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active = self.active;
        let (readable, live) = self
            .board
            .bg_tasks
            .iter()
            .find(|t| t.task.id == task_id)
            .map_or((false, false), |t| {
                (t.task.output_readable, t.task.status == TaskStatus::Running)
            });
        if readable {
            self.request_board_task_output(active, task_id.clone(), None, false, cx);
        }
        self.open_board_log_target(LogTarget::Background(task_id.clone()), window, cx);
        if readable && live {
            self.ensure_board_task_poll(active, task_id, cx);
        }
    }

    fn open_board_log_target(
        &mut self,
        selected: LogTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t.tr("Search log…", "搜索日志…")));
        let sub =
            cx.subscribe_in(
                &input,
                window,
                |this, state, event: &InputEvent, _, cx| match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { shift, .. } if !state.read(cx).is_composing() => {
                        if let Some(log) = &mut this.board.logs {
                            log.step(!shift);
                            cx.notify();
                        }
                    }
                    _ => {}
                },
            );
        let list = ListState::new(0, ListAlignment::Top, px(100.));
        self.board.logs = Some(LogView {
            selected,
            filter: Filter::All,
            runs: None,
            list_open: true,
            command_open: false,
            input: input.clone(),
            _subscription: sub,
            issues: false,
            wrap: true,
            list,
            source: None,
            pending: None,
            output: Output::default(),
            hit: 0,
        });
        input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    fn close_board_logs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.board.logs = None;
        if self.board.expanded_bg.is_none() {
            self.stop_board_task_poll();
        }
        self.composer.focus(window, cx);
        cx.notify();
    }

    fn board_log_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(log) = &mut self.board.logs else {
            return;
        };
        if log.input.read(cx).is_composing() || event.keystroke.is_ime_in_progress() {
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" => self.close_board_logs(window, cx),
            "f" if event.keystroke.modifiers.secondary(cx) => {
                log.input.update(cx, |s, cx| s.focus(window, cx))
            }
            _ => return,
        }
        window.prevent_default();
        cx.stop_propagation();
    }

    pub(super) fn render_board_logs(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let active = self.active;
        let row_key = self.live_board_row_key(active);
        let log = self.board.logs.as_mut().expect("log view");
        let filter = log.filter;
        // The input, focus and hover state can change without modifying a single run.
        // Keep the run list shared with GPUI's virtual rows until the model or filter changes.
        let (all_count, live_count, failed_count) = {
            let mut all = 0usize;
            let mut live = 0usize;
            let mut failed = 0usize;
            for item in &self.board.bg_tasks {
                let state = bg_run_state(&item.task);
                all += 1;
                if state.live() {
                    live += 1;
                }
                if state.failed() {
                    failed += 1;
                }
            }
            for entry in &self.board.items {
                if self.board.claimed_msg_ix.contains(&entry.msg_ix) {
                    continue;
                }
                if let Entry::Command(cmd) = &entry.item {
                    all += 1;
                    if cmd.state.live() {
                        live += 1;
                    }
                    if cmd.state.failed() {
                        failed += 1;
                    }
                }
            }
            (all, live, failed)
        };
        let runs = log
            .runs
            .get_or_insert_with(|| {
                let mut runs = Vec::new();
                for item in &self.board.bg_tasks {
                    let state = bg_run_state(&item.task);
                    if !filter.includes(state) {
                        continue;
                    }
                    let fire_at = item
                        .task
                        .schedule
                        .as_ref()
                        .filter(|s| s.mode == ScheduleMode::Timer)
                        .and_then(|s| s.fire_at);
                    runs.push(LogRun {
                        target: LogTarget::Background(item.task.id.clone()),
                        command: item
                            .task
                            .command
                            .clone()
                            .unwrap_or_else(|| item.task.title.clone()),
                        output: item.fallback_output.clone(),
                        state,
                        kind: bg_command_kind(item.task.kind),
                        started_at: item.task.started_at,
                        ended_at: item.task.ended_at,
                        fire_at,
                        is_schedule: item.task.schedule.is_some(),
                        is_background: true,
                        msg_ix: item.msg_ix,
                        task_id: Some(item.task.id.clone()),
                    });
                }
                for entry in self.board.items.iter().rev() {
                    if self.board.claimed_msg_ix.contains(&entry.msg_ix) {
                        continue;
                    }
                    if let Entry::Command(cmd) = &entry.item
                        && filter.includes(cmd.state)
                    {
                        runs.push(LogRun {
                            target: LogTarget::Message(entry.msg_ix),
                            command: cmd.command.clone(),
                            output: cmd.output.clone(),
                            state: cmd.state,
                            kind: cmd.kind,
                            started_at: 0,
                            ended_at: None,
                            fire_at: None,
                            is_schedule: false,
                            is_background: false,
                            msg_ix: Some(entry.msg_ix),
                            task_id: None,
                        });
                    }
                }
                runs.sort_by_key(|run| !run.state.live());
                Rc::new(runs)
            })
            .clone();
        let selected = runs
            .iter()
            .find(|run| run.target == log.selected)
            .or_else(|| runs.first())
            .cloned()
            .map(|mut run| {
                if let Some(task_id) = run.task_id.as_deref()
                    && let Some(out) = row_key
                        .as_ref()
                        .and_then(|key| self.live_board.output_for(active, key, task_id))
                    && (out.loaded || !out.text.is_empty())
                {
                    run.output = out.text.clone();
                }
                run
            });
        if let Some(run) = &selected {
            log.select(run.target.clone());
            log.refresh(run.output.clone(), cx);
        }
        let list_open = log.list_open;
        let selected_target = log.selected.clone();
        let mut root =
            col()
                .id("board-log-view")
                .w(px(width.max(0.)))
                .h(px(height.max(0.)))
                .min_w_0()
                .overflow_hidden()
                .on_key_down(cx.listener(Self::board_log_key))
                .child(
                    row()
                        .w_full()
                        .px(px(10.))
                        .h(px(38.))
                        .flex_none()
                        .gap(px(6.))
                        .child(
                            icon_button("log-close", "ArrowLeft01Icon", t.tr("Close", "关闭"), t)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_board_logs(window, cx)
                                })),
                        )
                        .child(title(t.tr("Command Runs", "命令运行记录"), t))
                        .child(
                            trigger(
                                "log-toggle-list",
                                if list_open {
                                    t.tr("Collapse list", "收起列表")
                                } else {
                                    t.tr("Show run list", "展开记录列表")
                                },
                                t,
                            )
                            .aria_expanded(list_open)
                            .size(px(24.))
                            .justify_center()
                            .flex_none()
                            .child(crate::ui::chevron_down_up(
                                "log-toggle-list-chev",
                                list_open,
                                14.,
                                t.c("text-tertiary"),
                                t,
                            ))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(log) = &mut this.board.logs {
                                    log.list_open = !log.list_open;
                                    cx.notify();
                                }
                            })),
                        ),
                );
        if let Some(list_body) =
            crate::ui::disclosure_opt("board-log-list", list_open, t, window, cx, |_, cx| {
                let mut block = col().w_full().flex_none();
                let mut filters = row()
                    .w_full()
                    .flex_none()
                    .px(px(10.))
                    .pb(px(5.))
                    .gap(px(4.));
                for (i, (choice, base_label, count)) in [
                    (Filter::All, t.tr("All", "全部"), all_count),
                    (Filter::Live, t.tr("Live", "运行中"), live_count),
                    (Filter::Failed, t.tr("Failed", "失败"), failed_count),
                ]
                .into_iter()
                .enumerate()
                {
                    let label = format!("{base_label} ({count})");
                    filters = filters.child(
                        trigger(("log-filter", i), label.clone(), t)
                            .px(px(9.))
                            .py(px(4.))
                            .when(filter == choice, |d| d.bg(t.c("bg-selected")))
                            .child(hint(label, t).text_color(if filter == choice {
                                t.c("text-primary")
                            } else {
                                t.c("text-tertiary")
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(log) = &mut this.board.logs {
                                    log.filter = choice;
                                    log.invalidate_runs();
                                    cx.notify();
                                }
                            })),
                    );
                }
                block = block.child(filters);
                if !runs.is_empty() {
                    let h = (runs.len() as f32 * (t.ui + 17.)).min(height * 0.22);
                    let weak = cx.weak_entity();
                    let run_list =
                        uniform_list("board-log-runs", runs.len(), move |range, _, _| {
                            range
                                .map(|index| {
                                    let run = &runs[index];
                                    let target = run.target.clone();
                                    let weak = weak.clone();
                                    let label = title_for_command(&run.command);
                                    trigger(("board-run", index), label.clone(), t)
                                        .h(px(t.ui + 17.))
                                        .w_full()
                                        .px(px(9.))
                                        .gap(px(6.))
                                        .when(selected_target == target, |d| {
                                            d.bg(t.c("bg-selected"))
                                        })
                                        .child(icon(
                                            command_icon(run.kind),
                                            13.,
                                            t.c("text-tertiary"),
                                        ))
                                        .child(title(label, t))
                                        .child(state_pill(run.state, t))
                                        .on_click(move |_, _, cx| {
                                            let _ = weak.update(cx, |this, cx| {
                                                if let Some(log) = &mut this.board.logs {
                                                    log.select(target.clone());
                                                }
                                                if let LogTarget::Background(task_id) = &target {
                                                    this.request_board_task_output(
                                                        active,
                                                        task_id.clone(),
                                                        None,
                                                        false,
                                                        cx,
                                                    );
                                                    this.ensure_board_task_poll(
                                                        active,
                                                        task_id.clone(),
                                                        cx,
                                                    );
                                                } else if this.board.expanded_bg.is_none() {
                                                    this.stop_board_task_poll();
                                                }
                                                cx.notify();
                                            });
                                        })
                                })
                                .collect::<Vec<_>>()
                        });
                    block = block.child(
                        div()
                            .w_full()
                            .flex_none()
                            .px(px(6.))
                            .pb(px(5.))
                            .child(run_list.h(px(h)).w_full()),
                    );
                }
                block.into_any_element()
            })
        {
            root = root.child(list_body);
        }
        let Some(run) = selected else {
            return root
                .child(
                    hint(
                        t.tr("No matching command runs.", "没有匹配的命令运行记录。"),
                        t,
                    )
                    .p(px(14.)),
                )
                .into_any_element();
        };
        root.child(self.board_log_details(&run, cx))
            .into_any_element()
    }

    fn board_log_details(&self, run: &LogRun, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let active = self.active;
        let code = self.settings.code_family();
        let code_px = self.settings.code_px();
        let log = self.board.logs.as_ref().expect("log details");
        let expanded = log.command_open;
        let row_key = self.live_board_row_key(active);
        let row_state = row_key
            .as_ref()
            .and_then(|key| self.live_board.row_for(active, key));
        let bg_task = run
            .task_id
            .as_deref()
            .and_then(|id| self.board.bg_tasks.iter().find(|b| b.task.id == id))
            .map(|b| &b.task);
        let live_out = run
            .task_id
            .as_deref()
            .and_then(|id| row_state.and_then(|r| r.outputs.get(id)));

        let mut heading = col()
            .w_full()
            .flex_none()
            .gap(px(6.))
            .p(px(10.))
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .child(
                row()
                    .w_full()
                    .gap(px(6.))
                    .child(title(t.tr("Command", "命令"), t))
                    .child(state_pill(run.state, t))
                    .when_some(run.msg_ix, |r, msg| r.child(self.locate_button(msg, cx))),
            )
            .child(
                trigger(
                    "log-expand-command",
                    t.tr("Full command", "展开完整命令"),
                    t,
                )
                .w_full()
                .min_w_0()
                .gap(px(6.))
                .aria_expanded(expanded)
                .child(
                    div()
                        .id("log-command-text")
                        .flex_1()
                        .min_w_0()
                        .font_family(code)
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("text-secondary"))
                        .when(!expanded, |d| d.truncate())
                        .when(expanded, |d| d.max_h(px(92.)).overflow_y_scroll())
                        .child(run.command.clone()),
                )
                .child(crate::ui::chevron_down_up(
                    "log-expand-command-chev",
                    expanded,
                    12.,
                    t.c("text-tertiary"),
                    t,
                ))
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(log) = &mut this.board.logs {
                        log.command_open = !log.command_open;
                        cx.notify();
                    }
                })),
            );
        let mut tools = detail_actions().child(copy_button(
            "log-copy-command",
            t.tr("Copy command", "复制命令"),
            run.command.clone(),
            t,
            cx,
        ));
        if !log.output.plain.is_empty() && log.pending.is_none() {
            tools = tools.child(
                action(
                    "log-copy",
                    Some("Copy01Icon"),
                    t.tr("Copy log", "复制日志"),
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(log) = &this.board.logs {
                        cx.write_to_clipboard(ClipboardItem::new_string(log.output.plain.clone()));
                        this.notice(this.theme.tr("Copied", "已复制"), cx);
                    }
                })),
            );
        }
        if let Some(task) = bg_task {
            let live = task.status == TaskStatus::Running;
            if live || task.output_readable {
                let task_id = task.id.clone();
                let readable = task.output_readable;
                tools = tools.child(
                    action(
                        "log-bg-refresh",
                        Some("RefreshIcon"),
                        t.tr("Refresh", "刷新"),
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if readable {
                            this.request_board_task_output(active, task_id.clone(), None, true, cx);
                        }
                        if live {
                            this.refresh_live_board(active, cx);
                        }
                    })),
                );
            }
            if let Some(out) = live_out
                && out.has_earlier
                && out.start_offset > 0
            {
                let offset = out.start_offset;
                let task_id = task.id.clone();
                let loading_earlier = out.loading_earlier;
                tools = tools.child(
                    action(
                        "log-bg-earlier",
                        Some("ArrowUp01Icon"),
                        if loading_earlier {
                            t.tr("Loading…", "加载中…")
                        } else {
                            t.tr("Load earlier", "加载更早日志")
                        },
                        t,
                    )
                    .when(!loading_earlier, |b| {
                        b.on_click(cx.listener(move |this, _, _, cx| {
                            this.request_board_task_output(
                                active,
                                task_id.clone(),
                                Some(offset),
                                true,
                                cx,
                            );
                        }))
                    }),
                );
            }
            if live && task.stop_capability != StopCapability::None {
                let stopping = row_state.is_some_and(|r| r.stopping.contains(&task.id));
                let stop_requested = row_state.is_some_and(|r| r.stop_requested.contains(&task.id));
                let is_ask = task.stop_capability == StopCapability::AskAgent;
                let stop_id = task.id.clone();
                if stopping {
                    tools = tools.child(pill(
                        if is_ask {
                            t.tr("Requesting…", "正在请求取消…")
                        } else {
                            t.tr("Stopping…", "正在停止…")
                        },
                        t.c("danger-tint"),
                        t.c("danger"),
                        t,
                    ));
                } else {
                    tools = tools.child(
                        action(
                            "log-bg-stop",
                            Some(if is_ask {
                                "Message01Icon"
                            } else {
                                "StopCircleIcon"
                            }),
                            if is_ask {
                                if stop_requested {
                                    t.tr("Cancel requested", "已请求取消")
                                } else {
                                    t.tr("Request cancel", "请求取消")
                                }
                            } else {
                                t.tr("Stop", "停止")
                            },
                            t,
                        )
                        .when(!is_ask, |b| {
                            b.bg(t.c("danger-tint"))
                                .border_color(t.c("danger-border"))
                                .text_color(t.c("danger"))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.stop_board_task(active, stop_id.clone(), cx);
                        })),
                    );
                }
            }
        }
        let source_label = if run.is_schedule {
            t.tr("Schedule", "定时调度")
        } else if run.is_background {
            t.tr("Background", "后台任务")
        } else {
            t.tr("Command", "对话命令")
        };
        let duration_text = format_task_metric(
            run.started_at,
            run.ended_at,
            run.fire_at,
            run.state.live(),
            now_unix_ms(),
        );
        let total_bytes = live_out
            .map(|o| (o.total_bytes as usize).max(run.output.len()))
            .unwrap_or(run.output.len());
        let size_text = if t.zh {
            format!(
                "{} 行 · {}",
                log.output.total_lines,
                format_byte_size(total_bytes)
            )
        } else {
            format!(
                "{} lines · {}",
                log.output.total_lines,
                format_byte_size(total_bytes)
            )
        };
        let mut meta_strip = row().w_full().flex_wrap().gap(px(10.)).child(hint(
            format!("{} {}", t.tr("Source:", "来源："), source_label),
            t,
        ));
        if let Some(dur) = duration_text {
            meta_strip =
                meta_strip.child(hint(format!("{} {dur}", t.tr("Duration:", "时长：")), t));
        }
        if !run.is_schedule {
            meta_strip = meta_strip.child(hint(size_text, t));
        }
        heading = heading.child(meta_strip).child(tools);
        if let Some(err) = live_out
            .and_then(|o| o.error.as_deref())
            .map(|code| crate::host::live::label(code, t))
        {
            heading = heading.child(hint(err, t).text_color(t.c("danger")));
        }
        if let Some(task) = bg_task
            && let Some(err) = row_state
                .and_then(|r| r.stop_errors.get(&task.id))
                .map(|code| crate::host::live::label(code, t))
        {
            heading = heading.child(hint(err, t).text_color(t.c("danger")));
        }
        let mut body = col().flex_1().min_h_0().w_full().child(heading);
        if run.output.is_empty() {
            let empty_msg = if live_out.is_some_and(|o| o.loading) {
                t.tr("Loading output…", "正在读取输出…")
            } else if bg_task.is_some_and(|task| !task.output_readable) {
                t.tr(
                    "Live output is unavailable for this task.",
                    "此任务不支持读取实时输出。",
                )
            } else {
                t.tr(
                    "This command has not produced any captured output yet.",
                    "该命令尚未产生可捕获的标准输出。",
                )
            };
            return body.child(hint(empty_msg, t).p(px(14.)));
        }
        let n = if log.pending.is_some() {
            0
        } else {
            log.output.hits.len()
        };
        let mut search = row()
            .w_full()
            .min_w_0()
            .px(px(10.))
            .gap(px(5.))
            .flex_none()
            .child(icon("Search01Icon", 13., t.c("text-tertiary")))
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&log.input)
                        .appearance(false)
                        .aria_label(t.tr("Search log", "搜索日志")),
                ),
            );
        if !log.input.read(cx).value().is_empty() {
            let current = if n == 0 { 0 } else { log.hit + 1 };
            search = search.child(hint(format!("{current}/{n}"), t));
            for (forward, glyph, label) in [
                (false, "ArrowUp01Icon", t.tr("Previous match", "上一处匹配")),
                (true, "ArrowDown01Icon", t.tr("Next match", "下一处匹配")),
            ] {
                search = search.child(
                    icon_button(("log-hit", usize::from(forward)), glyph, label, t).on_click(
                        cx.listener(move |this, _, _, cx| {
                            if let Some(log) = &mut this.board.logs {
                                log.step(forward);
                                cx.notify();
                            }
                        }),
                    ),
                );
            }
            search = search.child(
                icon_button(
                    "log-clear",
                    "Cancel01Icon",
                    t.tr("Clear search", "清除搜索"),
                    t,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    if let Some(log) = &this.board.logs {
                        log.input.update(cx, |state, cx| {
                            state.set_value("", window, cx);
                            state.focus(window, cx);
                        });
                    }
                })),
            );
        }
        let issue_label = if log.output.issue_count > 0 {
            format!(
                "{} ({})",
                t.tr("Warnings & Errors", "警告与错误"),
                log.output.issue_count
            )
        } else {
            t.tr("Warnings & Errors", "警告与错误").to_owned()
        };
        let mut tools = detail_actions()
            .flex_none()
            .px(px(10.))
            .py(px(6.))
            .child(
                trigger("log-issues", issue_label.clone(), t)
                    .py(px(4.))
                    .px(px(6.))
                    .when(log.issues, |d| d.bg(t.c("warning-tint")))
                    .child(hint(issue_label, t).when(log.issues, |d| d.text_color(t.c("warning"))))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(log) = &mut this.board.logs {
                            log.issues = !log.issues;
                            cx.notify();
                        }
                    })),
            )
            .child(
                trigger("log-wrap", t.tr("Wrap", "自动换行"), t)
                    .py(px(4.))
                    .px(px(6.))
                    .when(log.wrap, |d| d.bg(t.c("bg-selected")))
                    .child(hint(t.tr("Wrap", "自动换行"), t))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(log) = &mut this.board.logs {
                            log.wrap = !log.wrap;
                            log.list.remeasure();
                            cx.notify();
                        }
                    })),
            )
            .child(
                hint(
                    format_byte_size(
                        live_out
                            .map(|o| (o.total_bytes as usize).max(run.output.len()))
                            .unwrap_or(run.output.len()),
                    ),
                    t,
                )
                .ml_auto(),
            );
        if run.state.live() {
            tools = tools.child(
                icon_button(
                    "log-tail",
                    "ArrowDown02Icon",
                    t.tr("Jump to live", "回到底部实时输出"),
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(log) = &mut this.board.logs {
                        log.list.set_follow_mode(FollowMode::Tail);
                        log.list.scroll_to_end();
                        cx.notify();
                    }
                })),
            );
        }
        body = body.child(search).child(tools);
        if let (Some(task), Some(out)) = (bg_task, live_out)
            && ((out.has_earlier && out.start_offset > 0) || out.earlier_error.is_some())
        {
            let task_id = task.id.clone();
            let offset = out.start_offset;
            let loading_earlier = out.loading_earlier;
            let earlier_err = out
                .earlier_error
                .as_deref()
                .map(|code| crate::host::live::label(code, t));
            let shown_bytes = out
                .total_bytes
                .saturating_sub(out.start_offset)
                .min(out.total_bytes) as usize;
            let summary_text = if let Some(err) = earlier_err {
                err.to_owned()
            } else if t.zh {
                format!(
                    "已显示最近 {} / 共 {}",
                    format_byte_size(shown_bytes),
                    format_byte_size(out.total_bytes as usize)
                )
            } else {
                format!(
                    "Showing latest {} of {}",
                    format_byte_size(shown_bytes),
                    format_byte_size(out.total_bytes as usize)
                )
            };
            body = body.child(
                row()
                    .w_full()
                    .flex_none()
                    .px(px(10.))
                    .py(px(5.))
                    .gap(px(8.))
                    .bg(t.c("bg-subtle"))
                    .border_y_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        hint(summary_text, t)
                            .flex_1()
                            .when(out.earlier_error.is_some(), |h| h.text_color(t.c("danger"))),
                    )
                    .when(out.has_earlier && offset > 0, |r| {
                        r.child(
                            action(
                                "log-earlier-banner-btn",
                                Some("ArrowUp01Icon"),
                                if loading_earlier {
                                    t.tr("Loading…", "加载中…")
                                } else if out.earlier_error.is_some() {
                                    t.tr("Retry", "重试")
                                } else {
                                    t.tr("Load earlier lines", "加载更早日志")
                                },
                                t,
                            )
                            .when(!loading_earlier, |b| {
                                b.on_click(cx.listener(move |this, _, _, cx| {
                                    this.request_board_task_output(
                                        active,
                                        task_id.clone(),
                                        Some(offset),
                                        true,
                                        cx,
                                    );
                                }))
                            }),
                        )
                    }),
            );
        }
        if log.pending.is_some() {
            return body.child(hint(t.tr("Loading log…", "正在加载日志…"), t).p(px(14.)));
        }
        if log.output.lines.is_empty() {
            return body
                .child(hint(t.tr("No warnings or errors.", "没有警告或错误。"), t).p(px(14.)));
        }
        let state = log.list.clone();
        let lines = list(
            state.clone(),
            cx.processor(move |this, ix: usize, _, _| {
                this.board.logs.as_ref().map_or_else(
                    || div().into_any_element(),
                    |log| log.line(ix, t, code, code_px),
                )
            }),
        );
        body.child(
            div()
                .relative()
                .flex_1()
                .w_full()
                .min_h_0()
                .py(px(6.))
                .bg(t.c("bg-code-block"))
                .child(lines.size_full())
                .child(
                    div().absolute().inset_0().child(
                        Scrollbar::vertical(&state)
                            .id("board-log-scrollbar")
                            .viewport_from_layout(),
                    ),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_search_uses_visible_line_numbers_and_byte_ranges() {
        let text = "all good\r\n\x1b[31merror: 失败 错误\x1b[0m\r\n[warn] 错误 错误\r\nend";
        let out = Output::parse(text, "错误", true);
        assert_eq!(out.hits, [(0, 0), (1, 0), (1, 1)]);
        assert_eq!(out.lines[0].number, 2);
        assert_eq!(out.lines[1].number, 3);
        assert_eq!(out.lines[0].level, LogLineLevel::Error);
        assert_eq!(out.lines[1].level, LogLineLevel::Warn);
        assert_eq!(out.lines[0].ansi[0].1, AnsiTone::Red);
        for &(line, hit) in &out.hits {
            let l = &out.lines[line];
            assert_eq!(&l.text[l.hits[hit].clone()], "错误");
        }
        assert_eq!(
            out.plain,
            "all good\nerror: 失败 错误\n[warn] 错误 错误\nend"
        );
    }

    #[test]
    fn copied_log_retains_empty_lines_and_trailing_newlines() {
        for text in ["", "test", "test\n", "test\n\n", "\n\nend", "\n"] {
            assert_eq!(Output::parse(text, "", false).plain, text);
        }
    }

    #[test]
    fn live_and_failed_filters_do_not_treat_unknown_as_success_or_failure() {
        assert!(Filter::Live.includes(RunState::Running));
        assert!(Filter::Failed.includes(RunState::Exit(-1)));
        assert!(Filter::Failed.includes(RunState::Failed));
        assert!(!Filter::Failed.includes(RunState::Stopped));
        assert!(!Filter::Failed.includes(RunState::Recorded));
        assert!(!Filter::Live.includes(RunState::Recorded));
    }
}
