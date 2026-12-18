use super::{
    Channels, SideSessionState, card_ring_shadow, clean_quote_excerpt, context_tool_button,
    route_note,
};
use crate::{
    Page, Pane, Workbench,
    session::{FAKE_AGENT, Message},
    sidechat::{Command, Entry, Queued, Route, Status},
    ui::{Theme, col, icon, row, test_target},
};
use gpui::{
    AnyElement, App, ClipboardItem, Context, Div, Entity, EntityInputHandler as _, FontWeight,
    ScrollHandle, SharedString, Stateful, Window, div, prelude::*, px,
};
use gpui_component::{
    Sizable as _,
    input::{Enter, Escape, Textarea, TextareaState},
    tooltip::Tooltip,
};

#[derive(Default)]
pub(super) struct Live {
    submitted: bool,
    editing: Option<Queued>,
    restored: Option<Queued>,
    scroll: ScrollHandle,
    tail: Option<(String, usize, Status)>,
}

impl Live {
    pub(super) fn edited(&mut self) {
        self.submitted = false;
    }

    fn has_pending_draft(&self) -> bool {
        self.editing.as_ref().is_some_and(queued_has_content)
            || self.restored.as_ref().is_some_and(queued_has_content)
    }
}

fn queued_has_content(item: &Queued) -> bool {
    !item.question.trim().is_empty()
        || item
            .quote
            .as_deref()
            .is_some_and(|quote| !quote.trim().is_empty())
}

fn side_draft_has_content(text: &str, quote: Option<&str>, live: &Live) -> bool {
    !text.trim().is_empty()
        || quote.is_some_and(|quote| !quote.trim().is_empty())
        || live.has_pending_draft()
}

impl Channels {
    pub(crate) fn has_unsent_draft(&self, cx: &App, available: impl Fn(usize) -> bool) -> bool {
        self.side_sessions.iter().any(|(&id, side)| {
            if !available(id) {
                return false;
            }
            let text = side.input.read(cx).value();
            side_draft_has_content(&text, side.quote.as_deref(), &side.live)
        })
    }
}

pub(super) fn input(
    id: usize,
    input: &Entity<TextareaState>,
    height: f32,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let editor = input.clone();
    let escape = input.clone();
    test_target(div(), "side-input")
        .w_full()
        .min_w_0()
        .capture_action(cx.listener(move |this, action: &Enter, window, cx| {
            if editor.read(cx).is_composing() {
                editor.update(cx, |state, cx| state.unmark_text(window, cx));
                cx.stop_propagation();
            } else if action.secondary || (!action.shift && this.settings.send_with_enter) {
                cx.stop_propagation();
                this.submit_side_question(id, window, cx);
            } else {
                cx.propagate();
            }
        }))
        .capture_action(cx.listener(move |this, _: &Escape, window, cx| {
            if escape.read(cx).is_composing() {
                cx.propagate();
            } else {
                cx.stop_propagation();
                this.reveal_composer(window, cx);
            }
        }))
        .child(
            Textarea::new(input)
                .aria_label(t.tr("Side chat", "侧聊"))
                .small()
                .appearance(false)
                .bordered(false)
                .w_full()
                .min_h(px(30.))
                .max_h(px((height * 0.25).clamp(30., 160.)))
                .text_size(px(t.ui))
                .line_height(px(t.ui * 1.5))
                .text_color(t.c("text-primary")),
        )
}

fn can_clear_draft(
    unchanged: bool,
    current: &str,
    current_quote: Option<&str>,
    question: &str,
    quote: Option<&str>,
) -> bool {
    unchanged && current == question && current_quote == quote
}

fn quote_lines(text: &str) -> String {
    text.split('\n')
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn elapsed_label(ms: u64, zh: bool) -> String {
    let value = if ms < 10_000 {
        let tenths = ((ms + 50) / 100).max(1);
        format!("{}.{}", tenths / 10, tenths % 10)
    } else {
        (ms.saturating_add(500) / 1_000).to_string()
    };
    if zh {
        format!("{value} 秒")
    } else {
        format!("{value}s")
    }
}

fn restore_question(queued: &Queued, draft: &str, quote: Option<&str>) -> (String, Option<String>) {
    let mut text = queued.question.clone();
    // The input has one quote slot. Preserve the older quote inline if the
    // user has selected another passage while waiting for the acknowledgment.
    if let Some(old) = queued.quote.as_deref()
        && quote.is_some_and(|current| current != old)
    {
        text = format!("{}\n\n{text}", quote_lines(old));
    }
    if !draft.is_empty() {
        text.push('\n');
        text.push_str(draft);
    }
    (
        text,
        quote.map(str::to_owned).or_else(|| queued.quote.clone()),
    )
}

fn latest_answer(messages: &[Message]) -> Option<String> {
    messages.iter().rev().find_map(|message| match message {
        Message::Assistant(text) => clean_quote_excerpt(text),
        _ => None,
    })
}

fn action(
    id: &str,
    glyph: &'static str,
    label: &'static str,
    enabled: bool,
    show: bool,
    t: Theme,
) -> Stateful<Div> {
    test_target(row(), id)
        .id(SharedString::from(id.to_owned()))
        .role(gpui::Role::Button)
        .aria_label(label)
        .focusable()
        .tab_stop(enabled)
        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
        .flex_none()
        .justify_center()
        .h(px(24.))
        .px(px(5.))
        .gap(px(5.))
        .rounded(px(5.))
        .text_size(px(12.))
        .text_color(t.c("text-tertiary"))
        .when(enabled, |b| {
            b.cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-secondary")))
                .active(|s| s.bg(t.c("bg-selected")))
                .focus_visible(|s| s.bg(t.c("control-on-tint")))
        })
        .when(!enabled, |b| b.opacity(0.4))
        .child(icon(glyph, 13., t.c("text-tertiary")))
        .when(show, |b| b.child(label))
}

fn empty(agent: &'static str, route: Route, unavailable: Option<&'static str>, t: Theme) -> Div {
    let mut body = col()
        .flex_none()
        .my_auto()
        .px(px(4.))
        .pb(px(24.))
        .gap(px(12.))
        .child(
            row()
                .gap(px(8.))
                .text_size(px(14.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-primary"))
                .child(icon(agent, 16., t.c("text-primary")))
                .child(t.tr("Ask a side question", "发起侧聊")),
        );
    let lines = if let Some(reason) = unavailable {
        vec![
            reason,
            t.tr("You can keep drafting here.", "可以继续在这里起草问题。"),
        ]
    } else if matches!(route, Route::Claude | Route::Codex) {
        vec![
            if route == Route::Claude {
                t.tr(
                    "Claude can see the conversation, including the current turn.",
                    "Claude 可以看到主会话，包括正在进行的这一轮。",
                )
            } else {
                t.tr(
                    "Codex uses a temporary copy through the last completed turn.",
                    "Codex 使用截至上一轮结束时的临时会话副本。",
                )
            },
            t.tr(
                "Questions and answers stay separate from the main conversation.",
                "侧聊的问答不会写入主会话。",
            ),
        ]
    } else if route == Route::Fork {
        vec![
            t.tr(
                "The agent answers in a temporary copy of this session.",
                "智能体使用此会话的临时副本回答问题。",
            ),
            t.tr(
                "Sees the whole conversation so far. A tool call still running may be missing",
                "看得到到现在的全部对话，还在跑的那个工具调用不一定带上",
            ),
            t.tr(
                "Shares part of the session’s prompt cache. The fork takes a few seconds to open",
                "和主会话共用一部分缓存，复制要几秒",
            ),
            t.tr(
                "Does not interrupt it, and nothing enters the conversation",
                "不打断它，问答也不进对话",
            ),
        ]
    } else {
        vec![
            t.tr("The agent answers in a temporary session.", "智能体在临时会话中回答问题。"),
            t.tr("It gets the whole conversation when it fits the model’s window, else the first request and the latest turns", "放得下模型的窗口就带上全部对话，放不下带第一条请求和最近的几轮"),
            t.tr("The temporary session has its own prompt cache", "临时会话和主会话不共用缓存"),
            t.tr("Does not interrupt it, and nothing enters the conversation", "不打断它，问答也不进对话"),
        ]
    };
    let mut list = col()
        .gap(px(7.))
        .text_size(px(12.5))
        .line_height(px(18.))
        .text_color(t.c("text-secondary"));
    for line in lines {
        list = list.child(
            row()
                .items_start()
                .gap(px(8.))
                .child(
                    div()
                        .w(px(8.))
                        .flex_none()
                        .text_color(t.c("text-tertiary"))
                        .child("•"),
                )
                .child(div().flex_1().min_w_0().child(line)),
        );
    }
    body = body.child(list);
    body
}

fn quote_block(text: &str, t: Theme) -> Div {
    div()
        .min_w_0()
        .border_l_2()
        .border_color(t.c("border-strong"))
        .pl(px(8.))
        .text_size(px(12.))
        .line_height(px(17.))
        .text_color(t.c("text-secondary"))
        .line_clamp(2)
        .child(text.to_owned())
}

#[allow(clippy::too_many_arguments)]
fn composer(
    id: usize,
    side: &SideSessionState,
    width: f32,
    height: f32,
    agent: &'static str,
    model: String,
    effort: Option<String>,
    enabled: bool,
    answering: bool,
    pending: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let input_state = side.input.read(cx);
    let can_send = enabled && !input_state.is_composing() && !input_state.value().trim().is_empty();
    let label = if pending {
        t.tr("Waiting for the host", "等待主机确认")
    } else if answering {
        t.tr("Queue follow-up", "排队追问")
    } else {
        t.tr("Ask", "问")
    };
    let glyph = if pending {
        "Loading03Icon"
    } else if answering && can_send {
        "LeftToRightListNumberIcon"
    } else {
        "ArrowUp02Icon"
    };
    let send =
        test_target(row(), "side-send")
            .id("side-send")
            .role(gpui::Role::Button)
            .aria_label(label)
            .focusable()
            .tab_stop(can_send)
            .flex_none()
            .size(px(28.))
            .rounded_full()
            .justify_center()
            .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
            .when(can_send, |d| {
                d.cursor_pointer()
                    .bg(t.c("switch-on"))
                    .hover(|s| s.bg(t.c("control-on")))
                    .active(|s| s.opacity(0.8))
                    .focus_visible(|s| s.border_1().border_color(t.c("focus")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.submit_side_question(id, window, cx)
                    }))
            })
            .when(!can_send, |d| d.bg(t.c("bg-subtle")))
            .child(icon(
                glyph,
                15.,
                if can_send {
                    t.c("on-fill")
                } else if pending {
                    t.c("control-on")
                } else {
                    t.c("text-tertiary").opacity(0.52)
                },
            ));
    let tip = t.tr(
        "Side chat follows the main conversation’s settings.",
        "侧聊沿用主会话设置。",
    );
    let controls = row()
        .w_full()
        .min_w_0()
        .gap(px(4.))
        .when(agent == FAKE_AGENT, |d| {
            d.child(context_tool_button(
                "side-images",
                "Image01Icon",
                t.tr(
                    "Images are unavailable in this preview.",
                    "此预览暂不支持图片。",
                ),
                true,
                t,
            ))
        })
        .child(
            row()
                .id("side-model-fixed")
                .gap(px(5.))
                .px(px(6.))
                .opacity(0.76)
                .min_w_0()
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                .child(icon(agent, 14., t.c("text-secondary")))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(t.c("text-secondary"))
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(model),
                )
                .when(agent == FAKE_AGENT, |el| {
                    el.child(icon("ArrowDown01Icon", 10., t.c("text-tertiary")))
                }),
        )
        .when_some(effort.filter(|_| width >= 318.), |d, label| {
            d.child(
                row()
                    .id("side-effort-fixed")
                    .min_w_0()
                    .px(px(6.))
                    .gap(px(5.))
                    .opacity(0.76)
                    .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                    .child(icon("AiBrain01Icon", 13., t.c("text-secondary")))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-secondary"))
                            .child(label),
                    )
                    .when(agent == FAKE_AGENT, |el| {
                        el.child(icon("ArrowDown01Icon", 10., t.c("text-tertiary")))
                    }),
            )
        })
        .when(agent == FAKE_AGENT && width >= 400., |d| {
            d.child(
                row()
                    .id("side-fast-fixed")
                    .flex_none()
                    .gap(px(4.))
                    .px(px(6.))
                    .opacity(0.65)
                    .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                    .child(icon("FlashIcon", 13., t.c("text-secondary")))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr("Fast", "快速")),
                    ),
            )
        })
        .child(div().flex_1())
        .child(send);
    let mut card = col()
        .flex_none()
        .w_full()
        .gap(px(6.))
        .p(px(8.))
        .rounded(px(14.))
        .bg(t.c("thread-card"))
        .shadow(card_ring_shadow(t));
    if let Some(quote) = &side.quote {
        card = card.child(
            row()
                .w_full()
                .items_start()
                .gap(px(6.))
                .pl(px(4.))
                .child(quote_block(quote, t).flex_1())
                .child(
                    action(
                        "side-unquote",
                        "Cancel01Icon",
                        t.tr("Remove quote", "去掉引用"),
                        true,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.active == id
                            && let Some(side) = this.channels.side_sessions.get_mut(&id)
                        {
                            side.quote = None;
                            side.live.edited();
                            cx.notify();
                        }
                    })),
                ),
        );
    }
    card.child(input(id, &side.input, height, t, cx))
        .child(controls)
}

fn queue(
    id: usize,
    items: &[Queued],
    enabled: bool,
    can_edit: bool,
    height: f32,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let count = items.len();
    let heading = if t.zh {
        format!("排队 {count} 条")
    } else {
        format!("{count} queued")
    };
    let mut list = col()
        .id(("side-queue-scroll", id))
        .w_full()
        .gap(px(2.))
        .max_h(px((height * 0.2).clamp(30., 152.)))
        .overflow_y_scroll();
    for (index, item) in items.iter().enumerate() {
        let tip = match &item.quote {
            Some(quote) => format!("> {quote}\n\n{}", item.question),
            None => item.question.clone(),
        };
        let mut line = row()
            .w_full()
            .flex_none()
            .gap(px(4.))
            .px(px(4.))
            .h(px(30.))
            .rounded(px(6.))
            .hover(|s| s.bg(t.c("bg-hover")))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(if index == 0 {
                        t.c("control-on")
                    } else {
                        t.c("text-tertiary")
                    })
                    .child((index + 1).to_string()),
            )
            .child(
                div()
                    .id(("side-queued", index))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(t.c("text-secondary"))
                    .child(item.question.clone())
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)),
            );
        for edit in [true, false] {
            let entry = item.id.clone();
            let (target, glyph, label) = if edit {
                (
                    format!("side-edit-{index}"),
                    "PencilEdit02Icon",
                    t.tr("Edit in the input", "放回输入框编辑"),
                )
            } else {
                (
                    format!("side-unqueue-{index}"),
                    "Cancel01Icon",
                    t.tr("Remove from queue", "移出队列"),
                )
            };
            let usable = enabled && (!edit || can_edit);
            line = line.child(
                action(&target, glyph, label, usable, false, t).when(usable, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        this.remove_side_queue(id, &entry, edit, cx)
                    }))
                }),
            );
        }
        list = list.child(line);
    }
    col()
        .w_full()
        .flex_none()
        .gap(px(4.))
        .p(px(6.))
        .rounded(px(10.))
        .bg(t.c("thread-card"))
        .shadow(card_ring_shadow(t))
        .child(
            row()
                .gap(px(6.))
                .px(px(4.))
                .text_size(px(11.5))
                .child(icon("LeftToRightListNumberIcon", 13., t.c("text-tertiary")))
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-secondary"))
                        .child(heading),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Sent after this answer", "本轮答完后依次发出")),
                ),
        )
        .child(list)
}

fn entry_row(
    id: usize,
    index: usize,
    entry: &Entry,
    enabled: bool,
    answering: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let mut bubble = col()
        .max_w(gpui::relative(0.88))
        .min_w_0()
        .gap(px(4.))
        .py(px(7.))
        .px(px(12.))
        .rounded(px(10.))
        .bg(t.c("thread-chip"))
        .text_size(px(t.ui))
        .line_height(px(t.ui * 1.5))
        .text_color(t.c("thread-ink"));
    if let Some(quote) = &entry.quote {
        bubble = bubble.child(quote_block(quote, t));
    }
    let mut block = test_target(col(), &format!("side-entry-{index}"))
        .w_full()
        .min_w_0()
        .flex_none()
        .gap(px(8.))
        .child(
            row()
                .w_full()
                .justify_end()
                .child(bubble.child(entry.question.clone())),
        );
    if entry.saw_fork && entry.status != Status::Failed {
        block = block.child(
            row()
                .gap(px(6.))
                .min_w_0()
                .child(icon("File01Icon", 12., t.c("text-tertiary")))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr(
                            "Saw the whole conversation · temporary fork",
                            "看到整段对话 · 临时副本",
                        )),
                ),
        );
    }
    if !entry.answer.is_empty() {
        block = block.child(
            crate::panes::side_markdown(&entry.answer, Theme { prose: t.ui, ..t }).p(px(0.)),
        );
    }
    let mut acts = row()
        .w_full()
        .min_w_0()
        .gap(px(2.))
        .flex_wrap()
        .text_size(px(12.))
        .text_color(t.c("text-tertiary"));
    let key = entry.id.clone();
    match entry.status {
        Status::Answering => {
            if entry.answer.is_empty() {
                acts = acts
                    .child(icon("Loading03Icon", 13., t.c("text-tertiary")))
                    .child(div().pl(px(5.)).child(t.tr("Answering…", "正在回答…")));
            }
            acts = acts.child(div().flex_1()).child(
                action(
                    "side-stop",
                    "StopCircleIcon",
                    t.tr("Stop", "停止"),
                    enabled,
                    true,
                    t,
                )
                .when(enabled, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        if this.can_use_side(id)
                            && this.sessions[id]
                                .side_chat
                                .chat
                                .entries
                                .iter()
                                .any(|e| e.id == key && e.status == Status::Answering)
                        {
                            this.send_side(id, Command::Stop, cx);
                        }
                    }))
                }),
            );
        }
        Status::Failed | Status::Stopped => {
            let retry = enabled && !answering;
            let failed = entry.status == Status::Failed;
            acts = acts
                .child(
                    div()
                        .pr(px(4.))
                        .when(failed, |d| d.text_color(t.c("danger")))
                        .child(if failed {
                            t.tr("Answer failed", "回答失败")
                        } else {
                            t.tr("Stopped", "已停止")
                        }),
                )
                .child(
                    action(
                        &format!("side-retry-{index}"),
                        "RefreshIcon",
                        t.tr("Retry", "重试"),
                        retry,
                        true,
                        t,
                    )
                    .when(retry, |b| {
                        b.on_click(
                            cx.listener(move |this, _, _, cx| this.retry_side_answer(id, &key, cx)),
                        )
                    }),
                );
        }
        Status::Answered if !entry.answer.is_empty() => {
            let quote_key = key.clone();
            acts = acts
                .child(
                    action(
                        &format!("side-insert-{index}"),
                        "QuoteDownIcon",
                        t.tr("Quote in composer", "引用到输入框"),
                        true,
                        true,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.use_side_answer(id, &quote_key, true, window, cx)
                    })),
                )
                .child(
                    action(
                        &format!("side-copy-{index}"),
                        "Copy01Icon",
                        t.tr("Copy", "复制"),
                        true,
                        true,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.use_side_answer(id, &key, false, window, cx)
                    })),
                );
        }
        Status::Answered => return block,
    }
    if entry.status == Status::Answered
        && let Some(ms) = entry.elapsed_ms
    {
        acts = acts.child(
            div()
                .px(px(6.))
                .text_size(px(11.5))
                .child(elapsed_label(ms, t.zh)),
        );
    }
    block.child(acts)
}

impl Workbench {
    fn retry_side_answer(&mut self, id: usize, entry: &str, cx: &mut Context<Self>) {
        if !self.can_use_side(id) {
            return;
        }
        let entries = &self.sessions[id].side_chat.chat.entries;
        if entries.iter().any(|e| e.status == Status::Answering) {
            return;
        }
        let Some(row) = entries
            .iter()
            .find(|e| e.id == entry && matches!(e.status, Status::Failed | Status::Stopped))
        else {
            return;
        };
        let command = Command::Ask {
            question: row.question.clone(),
            quote: row.quote.clone(),
        };
        if let Some(side) = self.channels.side_sessions.get_mut(&id) {
            side.live.edited();
        }
        self.send_side(id, command, cx);
    }

    fn use_side_answer(
        &mut self,
        id: usize,
        entry: &str,
        quote: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active != id || self.pane != Some(Pane::SideChat) {
            return;
        }
        let Some(row) = self.sessions[id]
            .side_chat
            .chat
            .entries
            .iter()
            .find(|e| e.id == entry && e.status == Status::Answered)
        else {
            return;
        };
        if quote {
            if self.composer.is_composing(cx) {
                self.notice(
                    self.theme.tr(
                        "Finish composing the current text first.",
                        "请先完成当前输入。",
                    ),
                    cx,
                );
                return;
            }
            let mut draft = self.composer.value(cx);
            if !draft.is_empty() {
                draft.push_str("\n\n");
            }
            draft.push_str(&quote_lines(&row.answer));
            draft.push_str("\n\n");
            self.sessions[id].draft = draft.clone();
            self.composer.set_value(draft, window, cx);
            self.reveal_composer(window, cx);
        } else {
            cx.write_to_clipboard(ClipboardItem::new_string(row.answer.clone()));
            self.notice(self.theme.tr("Copied", "已复制"), cx);
        }
    }
}

impl Workbench {
    pub(super) fn uses_host_side(&self, id: usize) -> bool {
        self.host.is_some() || self.sessions.get(id).is_some_and(|s| s.agent == FAKE_AGENT)
    }

    fn can_use_side(&self, id: usize) -> bool {
        self.active == id
            && self.page == Page::Chat
            && self.pane == Some(Pane::SideChat)
            && self.sessions.get(id).is_some_and(|s| {
                !s.messages.is_empty()
                    && s.side_chat.chat.route != Route::None
                    && !s.side_chat.pending()
            })
    }

    pub(super) fn submit_host_side(&mut self, id: usize, cx: &mut Context<Self>) {
        if !self.can_use_side(id) {
            return;
        }
        let Some(side) = self.channels.side_sessions.get(&id) else {
            return;
        };
        let input = side.input.read(cx);
        if input.is_composing() || input.value().trim().is_empty() {
            return;
        }
        let command = Command::Ask {
            question: input.value().to_string(),
            quote: side.quote.clone(),
        };
        let submitted = self.send_side(id, command, cx);
        if let Some(side) = self.channels.side_sessions.get_mut(&id) {
            side.live.submitted = submitted;
        }
    }

    pub(crate) fn side_accepted(
        &mut self,
        id: usize,
        question: &str,
        quote: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(side) = self.channels.side_sessions.get_mut(&id) else {
            return;
        };
        let submitted = std::mem::take(&mut side.live.submitted);
        let input = side.input.read(cx);
        if !input.is_composing()
            && can_clear_draft(
                submitted,
                &input.value(),
                side.quote.as_deref(),
                question,
                quote,
            )
        {
            side.quote = None;
            side.input
                .update(cx, |state, cx| state.set_value("", window, cx));
            cx.notify();
        }
    }

    fn remove_side_queue(&mut self, id: usize, entry: &str, edit: bool, cx: &mut Context<Self>) {
        if !self.can_use_side(id) {
            return;
        }
        let Some(item) = self.sessions[id]
            .side_chat
            .chat
            .queue
            .iter()
            .find(|q| q.id == entry)
        else {
            return;
        };
        let Some(side) = self.channels.side_sessions.get_mut(&id) else {
            return;
        };
        if edit && side.live.restored.is_some() {
            return;
        }
        side.live.editing = edit.then(|| item.clone());
        if !self.send_side(
            id,
            Command::Unqueue {
                entry: entry.to_owned(),
            },
            cx,
        ) && let Some(side) = self.channels.side_sessions.get_mut(&id)
        {
            side.live.editing = None;
        }
    }

    pub(crate) fn side_unqueued(
        &mut self,
        id: usize,
        entry: &str,
        ok: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(side) = self.channels.side_sessions.get_mut(&id) else {
            return;
        };
        let Some(item) = side.live.editing.take_if(|q| q.id == entry) else {
            return;
        };
        if ok {
            side.live.restored = Some(item);
            self.restore_side_question(id, window, cx);
        }
        cx.notify();
    }

    fn restore_side_question(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(side) = self.channels.side_sessions.get_mut(&id) else {
            return;
        };
        let input = side.input.read(cx);
        if input.is_composing() {
            return;
        }
        let Some(queued) = side.live.restored.take() else {
            return;
        };
        let (text, quote) = restore_question(&queued, &input.value(), side.quote.as_deref());
        side.quote = quote;
        side.live.edited();
        let focus = id == self.active
            && self.page == Page::Chat
            && self.pane == Some(Pane::SideChat)
            && self.overlay.is_none();
        side.input.update(cx, |state, cx| {
            state.set_value(text, window, cx);
            if focus {
                state.focus(window, cx);
            }
        });
        cx.notify();
    }

    pub(super) fn render_host_side(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = self.active;
        let t = self.theme;
        let session = &self.sessions[id];
        let state = &session.side_chat;
        let chat = &state.chat;
        let answering = chat.entries.iter().any(|e| e.status == Status::Answering);
        let unavailable = if session.messages.is_empty() {
            Some(t.tr(
                "Send a message in the main conversation first.",
                "请先在主会话发送一条消息。",
            ))
        } else if chat.route == Route::None || self.host.is_none() {
            Some(t.tr(
                "Side chat is unavailable for this session.",
                "此会话暂不支持侧聊。",
            ))
        } else {
            None
        };
        let enabled = unavailable.is_none() && !state.pending();
        let side = self
            .channels
            .side_sessions
            .get_mut(&id)
            .expect("side input initialized");
        let placeholder = if answering {
            t.tr("Queue a follow-up…", "排队一条追问…")
        } else if chat.entries.is_empty() {
            t.tr("Ask a question…", "问一句…")
        } else {
            t.tr("Ask a follow-up…", "追问…")
        };
        if side.input.read(cx).presentation().placeholder().as_ref() != placeholder {
            side.input.update(cx, |state, cx| {
                state.set_placeholder(placeholder, window, cx)
            });
        }
        let scroll = &side.live.scroll;
        let tail = chat
            .entries
            .last()
            .map(|e| (e.id.clone(), e.answer.len(), e.status));
        if tail != side.live.tail {
            let added = tail.as_ref().map(|e| &e.0) != side.live.tail.as_ref().map(|e| &e.0);
            if added || scroll.max_offset().y + scroll.offset().y < px(80.) {
                scroll.scroll_to_bottom();
            }
            side.live.tail = tail;
        }
        let mut body = col()
            .id(("side-history", id))
            .flex_1()
            .min_h_0()
            .w_full()
            .px(px(16.))
            .pt(px(4.))
            .pb(px(16.))
            .overflow_y_scroll()
            .track_scroll(scroll);
        if chat.entries.is_empty() {
            body = body.child(empty(session.agent, chat.route, unavailable, t));
        } else {
            let mut history = col().w_full().flex_none().mt_auto().gap(px(20.));
            if chat.omitted > 0 {
                let count = chat.omitted;
                history = history.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("text-tertiary"))
                        .child(if t.zh {
                            format!("有 {count} 条更早的侧聊未显示")
                        } else {
                            format!("{count} earlier entries omitted")
                        }),
                );
            }
            for (index, entry) in chat.entries.iter().enumerate() {
                history = history.child(entry_row(id, index, entry, enabled, answering, t, cx));
            }
            body = body.child(history);
        }

        let latest = latest_answer(&session.messages);
        let can_quote = latest.is_some() && latest != side.quote;
        let can_clear = enabled && (!chat.entries.is_empty() || !chat.queue.is_empty());
        let note = unavailable.unwrap_or_else(|| route_note(chat.route, t));
        let mut header = row()
            .w_full()
            .h(px(32.))
            .flex_none()
            .pl(px(12.))
            .pr(px(6.))
            .gap(px(2.))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(
                div()
                    .id("side-note")
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .child(note)
                    .tooltip(move |window, cx| Tooltip::new(note).build(window, cx)),
            )
            .child(
                test_target(row(), "side-quote").child(
                    context_tool_button(
                        "side-quote-latest",
                        "QuoteDownIcon",
                        t.tr("Quote the latest reply", "引用主会话最近的回答"),
                        !can_quote,
                        t,
                    )
                    .when(can_quote, |button| {
                        button.on_click(cx.listener(move |this, _, window, cx| {
                            if this.active == id
                                && let Some(side) = this.channels.side_sessions.get_mut(&id)
                            {
                                side.quote = latest.clone();
                                side.live.edited();
                                side.input.update(cx, |state, cx| state.focus(window, cx));
                                cx.notify();
                            }
                        }))
                    }),
                ),
            );
        if state.can_undo {
            header = header.child(
                action(
                    "side-undo",
                    "Undo02Icon",
                    t.tr("Undo clear", "撤销清空"),
                    enabled,
                    width >= 350.,
                    t,
                )
                .when(enabled, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        if this.can_use_side(id) {
                            this.send_side(id, Command::Clear { undo: true }, cx);
                        }
                    }))
                }),
            );
        }
        header = header.child(
            test_target(row(), "side-clear").child(
                context_tool_button(
                    "side-clear",
                    "Delete02Icon",
                    t.tr("Clear side chat", "清空侧聊"),
                    !can_clear,
                    t,
                )
                .when(can_clear, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        if this.can_use_side(id) {
                            this.send_side(id, Command::Clear { undo: false }, cx);
                        }
                    }))
                }),
            ),
        );
        let mut foot = col()
            .w_full()
            .flex_none()
            .gap(px(8.))
            .px(px(12.))
            .pb(px(12.));
        if !chat.queue.is_empty() {
            foot = foot.child(queue(
                id,
                &chat.queue,
                enabled,
                side.live.restored.is_none(),
                height,
                t,
                cx,
            ));
        }
        if side.live.restored.is_some() {
            foot = foot.child(
                action(
                    "side-restore",
                    "PencilEdit02Icon",
                    t.tr("Restore queued question", "放回输入框编辑"),
                    true,
                    true,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.restore_side_question(id, window, cx)
                })),
            );
        }
        let model = session
            .host_info
            .model
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| t.tr("Follow session", "跟随会话").to_owned());
        foot = foot.child(composer(
            id,
            side,
            width,
            height,
            session.agent,
            model,
            session
                .host_info
                .effort
                .clone()
                .filter(|s| !s.trim().is_empty()),
            enabled,
            answering,
            state.pending(),
            t,
            cx,
        ));
        let key = if self.settings.send_with_enter {
            "Enter"
        } else if cfg!(target_os = "macos") {
            "⌘↵"
        } else {
            "Ctrl+Enter"
        };
        let verb = if answering {
            t.tr("queues", "排队")
        } else {
            t.tr("asks", "问")
        };
        let hint = if height < 230. {
            None
        } else if let Some(reason) = unavailable {
            Some(reason.to_owned())
        } else {
            Some(format!(
                "{key} {verb} · {}",
                t.tr("Esc back to the conversation", "Esc 回到对话")
            ))
        };
        if let Some(hint) = hint {
            let shortcut = self.settings.shortcuts.label("sideChat");
            foot = foot.child(
                row()
                    .gap(px(8.))
                    .w_full()
                    .px(px(4.))
                    .text_size(px(11.))
                    .line_height(px(15.))
                    .text_color(t.c("text-tertiary"))
                    .child(div().min_w_0().flex_1().truncate().child(hint))
                    .when(width > 308., |d| {
                        d.child(
                            div()
                                .flex_none()
                                .child(format!("{shortcut} {}", t.tr("hides", "收起"))),
                        )
                    }),
            );
        }
        let footer = if height < 340. {
            col()
                .id(("side-footer-scroll", id))
                .w_full()
                .flex_none()
                .max_h(px((height - 64.).max(90.)))
                .overflow_y_scroll()
                .child(foot)
                .into_any_element()
        } else {
            foot.into_any_element()
        };
        col()
            .id(("host-side-chat", id))
            .w(px(width))
            .h(px(height))
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .bg(t.c("bg-app"))
            .child(header)
            .child(body)
            .child(footer)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_unchanged_submitted_draft_is_consumed() {
        let matches = |submitted, current, quote| {
            can_clear_draft(submitted, current, quote, "  question\n", Some("original"))
        };
        assert!(matches(true, "  question\n", Some("original")));
        assert!(!matches(true, "question", Some("original")));
        assert!(!matches(true, "  question\nmore", Some("original")));
        assert!(!matches(true, "  question\n", None));
        assert!(!matches(true, "  question\n", Some("another quote")));
        let mut live = Live {
            submitted: true,
            ..Live::default()
        };
        live.edited();
        // Re-entering exactly the same text is still a new draft.
        assert!(!matches(live.submitted, "  question\n", Some("original")));
    }

    #[test]
    fn queue_edit_preserves_both_quotes_and_text_entered_during_the_request() {
        let queued = Queued {
            id: "item".into(),
            question: "What changed?".into(),
            quote: Some("first\nsecond".into()),
        };
        assert_eq!(
            restore_question(&queued, "", None),
            ("What changed?".into(), Some("first\nsecond".into()))
        );
        assert_eq!(
            restore_question(&queued, "  new question\n", Some("new quote")),
            (
                "> first\n> second\n\nWhat changed?\n  new question\n".into(),
                Some("new quote".into())
            )
        );
        assert_eq!(
            restore_question(&queued, "next", Some("first\nsecond")),
            ("What changed?\nnext".into(), Some("first\nsecond".into()))
        );
    }

    #[test]
    fn latest_quote_uses_the_last_nonempty_main_answer() {
        let messages = [
            Message::Assistant("Answer\n here".into()),
            Message::User("New question".into()),
            Message::Assistant(String::new()),
        ];
        assert_eq!(latest_answer(&messages).as_deref(), Some("Answer here"));
        assert_eq!(latest_answer(&messages[1..]), None);
    }

    #[test]
    fn elapsed_uses_tenths_for_short_answers() {
        assert_eq!(elapsed_label(0, true), "0.1 秒");
        assert_eq!(elapsed_label(1250, false), "1.3s");
        assert_eq!(elapsed_label(11550, false), "12s");
    }

    #[test]
    fn side_draft_detection_covers_text_quotes_and_pending_restores() {
        let mut live = Live {
            submitted: true,
            ..Live::default()
        };
        assert!(!side_draft_has_content("", None, &live));
        assert!(!side_draft_has_content(" \n\t ", Some("   "), &live));
        assert!(side_draft_has_content("question", None, &live));
        assert!(side_draft_has_content("", Some("quoted passage"), &live));

        let blank = Queued {
            id: "q0".into(),
            question: "  ".into(),
            quote: Some("\n".into()),
        };
        live.editing = Some(blank.clone());
        live.restored = Some(blank);
        assert!(!side_draft_has_content("", None, &live));

        live.editing = Some(Queued {
            id: "q1".into(),
            question: "re-edit".into(),
            quote: None,
        });
        live.restored = None;
        assert!(side_draft_has_content("", None, &live));

        live.editing = None;
        live.restored = Some(Queued {
            id: "q2".into(),
            question: " ".into(),
            quote: Some("kept quote".into()),
        });
        assert!(side_draft_has_content("", None, &live));
    }
}
