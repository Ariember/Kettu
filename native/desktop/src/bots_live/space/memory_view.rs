//! Bot Memory section: pending external memory proposals (`bots.memoryProposals`)
//! plus full saved Bot memory (`layer: 'bot'`) list, search, and centered 720px document
//! reader/editor mirroring upstream `BotMemorySection` and `BotMemoryDocPage`.

use gpui::{
    ClipboardItem, Context, Div, FontWeight, MouseButton, SharedString, div, prelude::*, px,
};
use gpui_component::input::{Input, Textarea};

use super::model::{
    BotMemoryEntry, MEMORY_BODY_CHARS, MEMORY_DESCRIPTION_CHARS, MEMORY_TITLE_CHARS, MemoryDocMode,
    MemoryDocView, PendingOp, format_memory_markdown, validate_memory_draft,
};
use crate::{
    Workbench,
    pages::kit::{action_btn, empty_card, pill_badge},
    settings::controls::{danger_btn, ghost_btn_small, primary_btn_small, secondary_btn_small},
    ui::{col, icon, row, scrollbar},
};

fn source_label(entry: &BotMemoryEntry, t: crate::ui::Theme) -> SharedString {
    match entry.source_kind.as_str() {
        "plugin" => t.tr("Plugin", "插件").into(),
        "agent" => match entry.source_agent_id.as_deref() {
            Some(agent) if !agent.is_empty() => {
                if t.zh {
                    format!("智能体 · {agent}").into()
                } else {
                    format!("Agent · {agent}").into()
                }
            }
            _ => t.tr("Agent", "智能体").into(),
        },
        _ => t.tr("You", "由你写入").into(),
    }
}

impl Workbench {
    pub(super) fn render_space_memory_section(&self, bot_id: &str, cx: &mut Context<Self>) -> Div {
        if let Some(doc) = self.live_bots.space.memory_doc.as_ref() {
            return self.render_bot_memory_doc(bot_id, doc, cx);
        }

        let t = self.theme;
        let proposals = &self.live_bots.space.proposals;
        let mut wrap = col().w_full().gap(px(12.0));

        // 1. Pending external memory proposals (waiting for explicit user approval).
        if !proposals.is_empty() {
            let mut prop_col = col().w_full().gap(px(8.0)).child(
                row()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("warning"))
                            .child(t.tr("Waiting for your approval", "待审批的记忆提议")),
                    )
                    .child(pill_badge(
                        proposals.len().to_string(),
                        t.c("warning-tint"),
                        t.c("warning"),
                    )),
            );

            for (idx, prop) in proposals.iter().enumerate() {
                let busy = self.live_bots.space.has_pending_op(|op| {
                    matches!(op, PendingOp::AnswerProposal { entry_id, .. } if entry_id == &prop.entry_id)
                });
                let bot_rem = bot_id.to_owned();
                let sid_rem = prop.session_id.clone();
                let eid_rem = prop.entry_id.clone();
                let bot_skip = bot_id.to_owned();
                let sid_skip = prop.session_id.clone();
                let eid_skip = prop.entry_id.clone();

                let desc = if prop.description.is_empty() {
                    t.tr(
                        "Proposed from an outside session — requires your approval.",
                        "外部会话提议的记忆，要你点头才写入。",
                    )
                    .to_owned()
                } else if t.zh {
                    format!("{} · 外部来的记忆，要你点头才写入", prop.description)
                } else {
                    format!(
                        "{} · Proposed externally, awaits approval",
                        prop.description
                    )
                };

                prop_col = prop_col.child(
                    col()
                        .w_full()
                        .p(px(11.0))
                        .gap(px(6.0))
                        .rounded(px(9.0))
                        .border_1()
                        .border_color(t.c("warning"))
                        .bg(t.c("bg-app"))
                        .child(
                            row()
                                .gap(px(7.0))
                                .child(icon("Message01Icon", 14.0, t.c("warning")))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.c("text-primary"))
                                        .child(prop.title.clone()),
                                ),
                        )
                        .child(
                            div()
                                .whitespace_normal()
                                .text_size(px(12.0))
                                .text_color(t.c("text-secondary"))
                                .child(desc),
                        )
                        .child(
                            row()
                                .gap(px(6.0))
                                .child(primary_btn_small(
                                    t,
                                    ("bot-space-prop-rem", idx),
                                    t.tr("Remember", "记下"),
                                    !busy,
                                    cx,
                                    move |this, _, cx| {
                                        this.answer_memory_proposal(
                                            &bot_rem,
                                            sid_rem.clone(),
                                            eid_rem.clone(),
                                            "remember",
                                            cx,
                                        );
                                    },
                                ))
                                .child(ghost_btn_small(
                                    t,
                                    ("bot-space-prop-skip", idx),
                                    t.tr("Skip", "不记"),
                                    cx,
                                    move |this, _, cx| {
                                        if !busy {
                                            this.answer_memory_proposal(
                                                &bot_skip,
                                                sid_skip.clone(),
                                                eid_skip.clone(),
                                                "skip",
                                                cx,
                                            );
                                        }
                                    },
                                )),
                        ),
                );
            }
            wrap = wrap.child(prop_col);
        }

        // 2. Saved Bot memories (`layer: 'bot'`) list + search + New memory.
        let mem_snap = self.live_bots.space.memory_list.as_ref();
        let mem_enabled = mem_snap.is_none_or(|m| m.enabled);
        let layer_ready = mem_snap.is_none_or(|m| m.layer.state == "ready");
        let can_write = mem_enabled
            && layer_ready
            && mem_snap.is_none_or(|m| m.layer.capabilities.write)
            && !self.is_live_bot_home_offline();
        let backend_label: SharedString = match mem_snap {
            Some(m) if m.layer.external => m.layer.backend_name.clone().into(),
            _ => t.tr("Built-in", "内置记忆").into(),
        };
        let query = self
            .live_bots
            .space
            .memory_search_input
            .as_ref()
            .map(|e| e.read(cx).value().trim().to_ascii_lowercase())
            .unwrap_or_default();

        let bot_new = bot_id.to_owned();
        let bot_search_reload = bot_id.to_owned();
        let mut toolbar = row()
            .w_full()
            .flex_wrap()
            .justify_between()
            .gap(px(8.0))
            .child(
                row()
                    .flex_1()
                    .min_w(px(180.0))
                    .h(px(30.0))
                    .px(px(9.0))
                    .gap(px(6.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .bg(t.c("bg-app"))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(icon("Search01Icon", 13.0, t.c("text-tertiary")))
                    .when_some(
                        self.live_bots.space.memory_search_input.as_ref(),
                        |el, inp| {
                            el.child(
                                Input::new(inp)
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false)
                                    .w_full()
                                    .text_size(px(12.0))
                                    .px_0()
                                    .py_0(),
                            )
                        },
                    ),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(pill_badge(
                        backend_label,
                        t.c("bg-subtle"),
                        t.c("text-secondary"),
                    ))
                    .when(can_write, |el| {
                        el.child(
                            action_btn(
                                "bot-space-mem-new",
                                Some("Add01Icon"),
                                t.tr("New memory", "新建记忆"),
                                true,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.begin_create_bot_memory(&bot_new, window, cx);
                                },
                            )),
                        )
                    }),
            );

        if !mem_enabled {
            wrap = wrap.child(
                row()
                    .w_full()
                    .gap(px(8.0))
                    .px(px(12.0))
                    .py(px(9.0))
                    .rounded(px(9.0))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .bg(t.c("bg-subtle"))
                    .child(icon("InformationCircleIcon", 14.0, t.c("text-secondary")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(px(12.0))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr(
                                "Bot memory is currently turned off in Settings > Memory.",
                                "Bot 记忆已在「设置 › 记忆」中关闭，当前仅可浏览已有条目。",
                            )),
                    ),
            );
        } else if let Some(m) = mem_snap
            && m.layer.state != "ready"
        {
            wrap = wrap.child(
                row()
                    .w_full()
                    .gap(px(8.0))
                    .px(px(12.0))
                    .py(px(9.0))
                    .rounded(px(9.0))
                    .border_1()
                    .border_color(t.c("warning"))
                    .bg(t.c("warning-tint"))
                    .child(icon("Alert02Icon", 14.0, t.c("warning")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(px(12.0))
                            .text_color(t.c("text-primary"))
                            .child(if t.zh {
                                format!(
                                    "记忆后端「{}」当前状态为 {}，暂不可写入。",
                                    m.layer.backend_name, m.layer.state
                                )
                            } else {
                                format!(
                                    "Memory backend \"{}\" is {} and cannot be edited right now.",
                                    m.layer.backend_name, m.layer.state
                                )
                            }),
                    ),
            );
        }

        if let Some(m) = mem_snap
            && m.layer.capabilities.semantic_search
            && !query.is_empty()
        {
            toolbar = toolbar.child(secondary_btn_small(
                t,
                "bot-space-mem-semantic-search",
                t.tr("Search backend", "语义检索"),
                Some("Search01Icon"),
                cx,
                move |this, _, cx| {
                    let q = this
                        .live_bots
                        .space
                        .memory_search_input
                        .as_ref()
                        .map(|e| e.read(cx).value().trim().to_owned());
                    this.refresh_bot_memories(&bot_search_reload, q, cx);
                },
            ));
        }

        wrap = wrap.child(toolbar);

        let Some(snap) = mem_snap else {
            return wrap.child(
                div()
                    .py(px(10.0))
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Loading Bot memories…", "正在读取 Bot 记忆…")),
            );
        };

        let items: Vec<&BotMemoryEntry> = snap
            .items
            .iter()
            .filter(|e| {
                if query.is_empty() {
                    return true;
                }
                e.title.to_ascii_lowercase().contains(&query)
                    || e.description.to_ascii_lowercase().contains(&query)
                    || e.body.to_ascii_lowercase().contains(&query)
            })
            .collect();

        if items.is_empty() {
            return wrap.child(empty_card(
                "Notebook01Icon",
                if snap.items.is_empty() {
                    t.tr("No saved Bot memories yet", "还没有已保存的 Bot 记忆")
                } else {
                    t.tr("No matching memories", "没有匹配的记忆条目")
                },
                if snap.items.is_empty() {
                    t.tr(
                        "Facts this Bot learns or notes you write here are shared across all of its chats and work sessions.",
                        "此 Bot 记下的事实或你在这里手写的条目，会在它的所有对话与工作会话中共享。",
                    )
                } else {
                    t.tr(
                        "Try another keyword or clear the search box.",
                        "请换个关键词或清空搜索框。",
                    )
                },
                t,
            ));
        }

        let mut list_col = col().w_full().gap(px(6.0));
        for (idx, entry) in items.into_iter().enumerate() {
            let bot_open = bot_id.to_owned();
            let entry_open = entry.clone();
            let src = source_label(entry, t);
            let excerpt: Option<SharedString> = if !entry.description.is_empty() {
                Some(entry.description.clone().into())
            } else {
                entry
                    .body
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .map(|l| l.trim().chars().take(120).collect::<String>().into())
            };

            list_col = list_col.child(
                col()
                    .id(("bot-space-mem-row", idx))
                    .w_full()
                    .p(px(10.0))
                    .gap(px(4.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-app"))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_bot_memory_entry(&bot_open, entry_open.clone(), window, cx);
                    }))
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                row()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(6.0))
                                    .child(icon("Note01Icon", 13.5, t.c("text-secondary")))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.c("text-primary"))
                                            .child(entry.title.clone()),
                                    ),
                            )
                            .child(
                                row()
                                    .flex_none()
                                    .gap(px(5.0))
                                    .when(entry.read_only, |el| {
                                        el.child(pill_badge(
                                            t.tr("Read-only", "只读"),
                                            t.c("bg-subtle"),
                                            t.c("text-tertiary"),
                                        ))
                                    })
                                    .child(pill_badge(src, t.c("bg-subtle"), t.c("text-tertiary"))),
                            ),
                    )
                    .when_some(excerpt, |el, desc| {
                        el.child(
                            div()
                                .truncate()
                                .text_size(px(11.5))
                                .text_color(t.c("text-secondary"))
                                .child(desc),
                        )
                    }),
            );
        }

        wrap.child(list_col)
    }

    fn render_bot_memory_doc(
        &self,
        bot_id: &str,
        doc: &MemoryDocView,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mem_snap = self.live_bots.space.memory_list.as_ref();
        let mem_enabled = mem_snap.is_none_or(|m| m.enabled);
        let layer_ready = mem_snap.is_none_or(|m| m.layer.state == "ready");
        let caps = mem_snap.map(|m| &m.layer.capabilities);
        let entry_read_only = doc.entry.as_ref().is_some_and(|e| e.read_only);
        let offline = self.is_live_bot_home_offline();
        let can_edit = !offline
            && mem_enabled
            && layer_ready
            && !entry_read_only
            && caps.is_none_or(|c| c.update);
        let can_delete = !offline
            && mem_enabled
            && layer_ready
            && !entry_read_only
            && caps.is_none_or(|c| c.delete);
        let saving = self
            .live_bots
            .space
            .has_pending_op(|op| matches!(op, PendingOp::MemorySave { .. }));

        let mut head_actions = row().flex_wrap().gap(px(6.0));
        match doc.mode {
            MemoryDocMode::Read => {
                if let Some(entry) = doc.entry.as_ref() {
                    let md = format_memory_markdown(&entry.title, &entry.description, &entry.body);
                    head_actions = head_actions.child(secondary_btn_small(
                        t,
                        "bot-space-mem-doc-copy",
                        t.tr("Copy Markdown", "复制 Markdown"),
                        Some("Copy01Icon"),
                        cx,
                        move |this, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(md.clone()));
                            this.notice(this.theme.tr("Copied memory.", "已复制记忆内容。"), cx);
                        },
                    ));
                    if can_edit {
                        head_actions = head_actions.child(primary_btn_small(
                            t,
                            "bot-space-mem-doc-edit",
                            t.tr("Edit", "编辑"),
                            true,
                            cx,
                            |this, window, cx| {
                                this.begin_edit_bot_memory(window, cx);
                            },
                        ));
                    }
                    if can_delete {
                        let bot_del = bot_id.to_owned();
                        let entry_del = entry.clone();
                        head_actions = head_actions.child(danger_btn(
                            t,
                            "bot-space-mem-doc-delete",
                            t.tr("Delete", "删除"),
                            false,
                            cx,
                            move |this, window, cx| {
                                this.confirm_delete_bot_memory(
                                    bot_del.clone(),
                                    entry_del.clone(),
                                    window,
                                    cx,
                                );
                            },
                        ));
                    }
                }
            }
            MemoryDocMode::Edit | MemoryDocMode::Create => {
                let title_val = self
                    .live_bots
                    .space
                    .memory_title_input
                    .as_ref()
                    .map(|e| e.read(cx).value().to_string())
                    .unwrap_or_default();
                let desc_val = self
                    .live_bots
                    .space
                    .memory_desc_input
                    .as_ref()
                    .map(|e| e.read(cx).value().to_string())
                    .unwrap_or_default();
                let body_val = self
                    .live_bots
                    .space
                    .memory_body_input
                    .as_ref()
                    .map(|e| e.read(cx).value().to_string())
                    .unwrap_or_default();
                let valid = validate_memory_draft(&title_val, &desc_val, &body_val).is_ok();
                let bot_save = bot_id.to_owned();
                let is_create = doc.mode == MemoryDocMode::Create;
                head_actions = head_actions
                    .child(ghost_btn_small(
                        t,
                        "bot-space-mem-doc-cancel",
                        t.tr("Cancel", "取消"),
                        cx,
                        move |this, _, cx| {
                            if is_create {
                                this.live_bots.space.memory_doc = None;
                            } else if let Some(d) = this.live_bots.space.memory_doc.as_mut() {
                                d.mode = MemoryDocMode::Read;
                            }
                            cx.notify();
                        },
                    ))
                    .child(primary_btn_small(
                        t,
                        "bot-space-mem-doc-save",
                        if saving {
                            t.tr("Saving…", "保存中…")
                        } else {
                            t.tr("Save", "保存")
                        },
                        valid && !saving && !offline,
                        cx,
                        move |this, _, cx| {
                            if valid && !saving && !offline {
                                this.save_bot_memory_doc(&bot_save, cx);
                            }
                        },
                    ));
            }
        }

        let head = row()
            .w_full()
            .flex_wrap()
            .justify_between()
            .gap(px(8.0))
            .child(
                row()
                    .gap(px(8.0))
                    .min_w_0()
                    .child(secondary_btn_small(
                        t,
                        "bot-space-mem-doc-back",
                        t.tr("All memories", "返回列表"),
                        Some("ArrowLeft01Icon"),
                        cx,
                        |this, _, cx| {
                            this.live_bots.space.memory_doc = None;
                            this.live_bots.space.memory_doc_loading = false;
                            cx.notify();
                        },
                    ))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(match doc.mode {
                                MemoryDocMode::Create => {
                                    t.tr("New Bot memory", "新建 Bot 记忆").to_owned()
                                }
                                MemoryDocMode::Edit => {
                                    t.tr("Edit Bot memory", "编辑 Bot 记忆").to_owned()
                                }
                                MemoryDocMode::Read => doc
                                    .entry
                                    .as_ref()
                                    .map(|e| e.title.clone())
                                    .unwrap_or_else(|| t.tr("Memory", "记忆").to_owned()),
                            }),
                    ),
            )
            .child(head_actions);

        let body_section = match doc.mode {
            MemoryDocMode::Read => {
                if self.live_bots.space.memory_doc_loading && doc.entry.is_none() {
                    div()
                        .p(px(14.0))
                        .text_size(px(12.0))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Loading memory document…", "正在载入记忆正文…"))
                } else if let Some(entry) = doc.entry.as_ref() {
                    let scroll = self.live_bots.space.memory_scroll.clone();
                    let src = source_label(entry, t);
                    col()
                        .w_full()
                        .max_w(px(720.0))
                        .gap(px(10.0))
                        .child(
                            row()
                                .flex_wrap()
                                .gap(px(6.0))
                                .child(pill_badge(src, t.c("bg-subtle"), t.c("text-secondary")))
                                .when(entry.read_only, |el| {
                                    el.child(pill_badge(
                                        t.tr("Read-only entry", "只读条目"),
                                        t.c("warning-tint"),
                                        t.c("warning"),
                                    ))
                                }),
                        )
                        .when(!entry.description.is_empty(), |el| {
                            el.child(
                                div()
                                    .whitespace_normal()
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-secondary"))
                                    .child(entry.description.clone()),
                            )
                        })
                        .child(
                            div()
                                .relative()
                                .w_full()
                                .h(px(340.0))
                                .rounded(px(9.0))
                                .border_1()
                                .border_color(t.c("border-subtle"))
                                .bg(t.c("bg-app"))
                                .overflow_hidden()
                                .child(
                                    div()
                                        .id("bot-space-mem-read-scroll")
                                        .size_full()
                                        .overflow_y_scroll()
                                        .track_scroll(&scroll)
                                        .p(px(12.0))
                                        .pr(px(18.0))
                                        .child(
                                            div()
                                                .w_full()
                                                .whitespace_normal()
                                                .text_size(px(12.5))
                                                .line_height(px(19.0))
                                                .text_color(t.c("text-primary"))
                                                .child(entry.body.clone()),
                                        ),
                                )
                                .child(scrollbar("bot-space-mem-read-bar", &scroll, t)),
                        )
                } else {
                    empty_card(
                        "Notebook01Icon",
                        t.tr("Memory entry not found", "未找到该条记忆"),
                        t.tr(
                            "It may have been removed on the host.",
                            "该记忆可能已在宿主机上被删除。",
                        ),
                        t,
                    )
                }
            }
            MemoryDocMode::Edit | MemoryDocMode::Create => {
                let title_len = self
                    .live_bots
                    .space
                    .memory_title_input
                    .as_ref()
                    .map(|e| e.read(cx).value().trim().chars().count())
                    .unwrap_or(0);
                let desc_len = self
                    .live_bots
                    .space
                    .memory_desc_input
                    .as_ref()
                    .map(|e| e.read(cx).value().trim().chars().count())
                    .unwrap_or(0);
                let body_len = self
                    .live_bots
                    .space
                    .memory_body_input
                    .as_ref()
                    .map(|e| e.read(cx).value().trim().chars().count())
                    .unwrap_or(0);

                let mut form = col().w_full().max_w(px(720.0)).gap(px(10.0));
                if let Some(title_ent) = self.live_bots.space.memory_title_input.as_ref() {
                    form = form.child(
                        col()
                            .gap(px(4.0))
                            .child(
                                row()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-secondary"))
                                            .child(t.tr("Title", "标题")),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(if title_len > MEMORY_TITLE_CHARS {
                                                t.c("danger")
                                            } else {
                                                t.c("text-tertiary")
                                            })
                                            .child(format!("{title_len}/{MEMORY_TITLE_CHARS}")),
                                    ),
                            )
                            .child(
                                row()
                                    .w_full()
                                    .h(px(32.0))
                                    .px(px(10.0))
                                    .rounded(px(8.0))
                                    .border_1()
                                    .border_color(t.c("border-default"))
                                    .bg(t.c("bg-app"))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .child(
                                        Input::new(title_ent)
                                            .appearance(false)
                                            .bordered(false)
                                            .focus_bordered(false)
                                            .w_full()
                                            .text_size(px(12.5))
                                            .px_0()
                                            .py_0(),
                                    ),
                            ),
                    );
                }

                if let Some(desc_ent) = self.live_bots.space.memory_desc_input.as_ref() {
                    form = form.child(
                        col()
                            .gap(px(4.0))
                            .child(
                                row()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-secondary"))
                                            .child(t.tr(
                                                "Index summary (optional)",
                                                "索引摘要（可选）",
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(if desc_len > MEMORY_DESCRIPTION_CHARS {
                                                t.c("danger")
                                            } else {
                                                t.c("text-tertiary")
                                            })
                                            .child(format!(
                                                "{desc_len}/{MEMORY_DESCRIPTION_CHARS}"
                                            )),
                                    ),
                            )
                            .child(
                                row()
                                    .w_full()
                                    .h(px(32.0))
                                    .px(px(10.0))
                                    .rounded(px(8.0))
                                    .border_1()
                                    .border_color(t.c("border-default"))
                                    .bg(t.c("bg-app"))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .child(
                                        Input::new(desc_ent)
                                            .appearance(false)
                                            .bordered(false)
                                            .focus_bordered(false)
                                            .w_full()
                                            .text_size(px(12.0))
                                            .px_0()
                                            .py_0(),
                                    ),
                            ),
                    );
                }

                if let Some(body_ent) = self.live_bots.space.memory_body_input.as_ref() {
                    form = form.child(
                        col()
                            .gap(px(4.0))
                            .child(
                                row()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-secondary"))
                                            .child(t.tr("Content (Markdown)", "正文（Markdown）")),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(if body_len > MEMORY_BODY_CHARS {
                                                t.c("danger")
                                            } else {
                                                t.c("text-tertiary")
                                            })
                                            .child(format!("{body_len}/{MEMORY_BODY_CHARS}")),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .p(px(10.0))
                                    .rounded(px(8.0))
                                    .border_1()
                                    .border_color(t.c("border-default"))
                                    .bg(t.c("bg-app"))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .child(
                                        Textarea::new(body_ent)
                                            .appearance(false)
                                            .bordered(false)
                                            .w_full()
                                            .min_h(px(160.0))
                                            .text_size(px(12.5))
                                            .text_color(t.c("text-primary")),
                                    ),
                            ),
                    );
                }

                form
            }
        };

        col().w_full().gap(px(12.0)).child(head).child(body_section)
    }
}
