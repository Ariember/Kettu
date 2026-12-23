//! Structured Bot chat transcript cards (Markdown replies, real error details, collapsible tool
//! calls with live permission approval and read-only diff preview, plus Bot delivery, grant ask,
//! dispatch, work request, handoff, receipt, and change cards).
use gpui::{Div, FontWeight, SharedString, Stateful, div, prelude::*, px};

use crate::{
    Workbench,
    bots_live::{
        BotDiffPreview, GrantDraft, LiveTranscriptEntry, LiveTranscriptPermission,
        grant_level_label,
    },
    pages::kit::{action_btn, chip_btn, pill_badge, surface_card},
    panes::side_markdown,
    ui::{col, icon, row},
};

use super::session_status_label;

impl Workbench {
    pub(super) fn render_live_bot_diff_preview_card(
        &self,
        preview: &BotDiffPreview,
        cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let patch_copy = preview.patch.clone();
        let mut lines_col = col().w_full().gap(px(1.0));
        for (li, line) in preview.patch.lines().take(240).enumerate() {
            let (bg, fg) = if line.starts_with('+') && !line.starts_with("+++") {
                (Some(t.c("success-tint")), t.c("success"))
            } else if line.starts_with('-') && !line.starts_with("---") {
                (Some(t.c("danger-tint")), t.c("danger"))
            } else if line.starts_with("@@") {
                (Some(t.c("info-tint")), t.c("info"))
            } else {
                (None, t.c("text-secondary"))
            };
            lines_col = lines_col.child(
                div()
                    .id(("live-bot-diff-line", li))
                    .w_full()
                    .px(px(8.0))
                    .py(px(1.5))
                    .when_some(bg, |el, c| el.bg(c))
                    .font_family("JetBrains Mono")
                    .text_size(px(11.0))
                    .line_height(px(16.0))
                    .text_color(fg)
                    .whitespace_normal()
                    .child(if line.is_empty() {
                        " ".to_string()
                    } else {
                        line.to_string()
                    }),
            );
        }

        surface_card(t)
            .id("live-bot-diff-preview")
            .p(px(12.0))
            .gap(px(8.0))
            .border_color(t.c("border-default"))
            .child(
                row()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(6.0))
                            .child(icon("File01Icon", 13.5, t.c("text-secondary")))
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(preview.path.clone()),
                            )
                            .child(pill_badge(
                                format!("+{}", preview.added),
                                t.c("success-tint"),
                                t.c("success"),
                            ))
                            .child(pill_badge(
                                format!("-{}", preview.removed),
                                t.c("danger-tint"),
                                t.c("danger"),
                            ))
                            .child(pill_badge(
                                t.tr("Read-only diff", "只读差异"),
                                t.c("bg-subtle"),
                                t.c("text-tertiary"),
                            )),
                    )
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(
                                action_btn(
                                    "live-bot-diff-copy",
                                    Some("Copy01Icon"),
                                    t.tr("Copy patch", "复制补丁"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.copy_live_bot_text(patch_copy.clone(), cx);
                                    },
                                )),
                            )
                            .child(
                                action_btn(
                                    "live-bot-diff-close",
                                    Some("Cancel01Icon"),
                                    t.tr("Close", "关闭"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.live_bots.diff_preview = None;
                                        cx.notify();
                                    },
                                )),
                            ),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .max_h(px(320.0))
                    .overflow_hidden()
                    .rounded(px(7.0))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-app"))
                    .py(px(4.0))
                    .child(lines_col),
            )
    }

    pub(super) fn render_live_transcript_entry(
        &self,
        bot_id: &str,
        session_id: &str,
        ei: usize,
        entry: &LiveTranscriptEntry,
        cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        match entry.kind.as_str() {
            "user" => self.render_user_entry(ei, entry, cx),
            "agent" => self.render_agent_entry(ei, entry, cx),
            "error" => self.render_error_entry(ei, entry, cx),
            "tool" => self.render_tool_entry(bot_id, session_id, ei, entry, cx),
            "bot_delivery" => self.render_delivery_entry(bot_id, ei, entry, cx),
            "bot_target_access" | "bot_ssh_access" => {
                self.render_grant_ask_entry(bot_id, session_id, ei, entry, cx)
            }
            "bot_work_request" => self.render_work_request_entry(bot_id, ei, entry, cx),
            "bot_dispatch" => self.render_dispatch_entry(ei, entry, cx),
            "bot_handoff" => self.render_handoff_entry(ei, entry, cx),
            "bot_receipt" => self.render_receipt_entry(ei, entry, cx),
            "bot_change" => self.render_bot_change_entry(bot_id, session_id, ei, entry, cx),
            "interactive" => {
                let t = self.theme;
                let sid = session_id.to_owned();
                let title = match entry.interactive_kind.as_deref() {
                    Some("question" | "decision") => t.tr("Answer in session", "在会话中回答"),
                    Some("task_delivery") => t.tr("View result", "查看结果"),
                    _ if entry.needs_full_session => t.tr("Review in session", "在会话中处理"),
                    _ => t.tr("Open session", "打开会话"),
                };
                self.render_notice_entry(ei, entry, cx).child(
                    action_btn(
                        ("bot-open-interactive", ei),
                        None,
                        title,
                        entry.needs_full_session,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_live_bot_session_in_thread(&sid, window, cx);
                    })),
                )
            }
            _ => self.render_notice_entry(ei, entry, cx),
        }
    }

    fn render_user_entry(
        &self,
        ei: usize,
        entry: &LiveTranscriptEntry,
        cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let copy_text = entry.text.clone();
        let mut att_row = row().flex_wrap().gap(px(5.0));
        for (ai, att) in entry.attachments.iter().enumerate() {
            let glyph = match att.kind.as_str() {
                "image" => "Image01Icon",
                "folder" => "Folder01Icon",
                _ => "File01Icon",
            };
            att_row = att_row.child(
                row()
                    .id(("live-bot-user-att", ei * 32 + ai))
                    .gap(px(4.0))
                    .px(px(7.0))
                    .py(px(3.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-surface"))
                    .child(icon(glyph, 11.5, t.c("text-secondary")))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(t.c("text-secondary"))
                            .child(att.name.clone()),
                    ),
            );
        }

        col()
            .id(("live-bot-entry", ei))
            .p(px(10.0))
            .gap(px(6.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(t.c("border-default"))
            .bg(t.c("bg-selected"))
            .child(
                row()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("You", "你")),
                    )
                    .when(!copy_text.is_empty(), |el| {
                        el.child(
                            chip_btn(("live-bot-copy-user", ei), t.tr("Copy", "复制"), false, t)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.copy_live_bot_text(copy_text.clone(), cx);
                                })),
                        )
                    }),
            )
            .when(!entry.attachments.is_empty(), |el| el.child(att_row))
            .when(!entry.text.is_empty(), |el| {
                el.child(
                    div()
                        .whitespace_normal()
                        .text_size(px(12.5))
                        .line_height(px(18.5))
                        .text_color(t.c("text-primary"))
                        .child(entry.text.clone()),
                )
            })
    }

    fn render_agent_entry(
        &self,
        ei: usize,
        entry: &LiveTranscriptEntry,
        cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let copy_text = entry.text.clone();
        let body = if entry.text.trim().is_empty() && entry.streaming {
            div()
                .text_size(px(12.5))
                .text_color(t.c("text-tertiary"))
                .child(t.tr("Responding…", "正在回复…"))
        } else if entry.text.trim().is_empty() {
            div()
                .text_size(px(12.0))
                .text_color(t.c("text-tertiary"))
                .child(t.tr("(Empty reply)", "（空回复）"))
        } else {
            side_markdown(&entry.text, t)
        };

        col()
            .id(("live-bot-entry", ei))
            .p(px(11.0))
            .gap(px(6.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-app"))
            .child(
                row()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-tertiary"))
                                    .child("Bot"),
                            )
                            .when(entry.streaming, |el| {
                                el.child(pill_badge(
                                    t.tr("Streaming", "输出中"),
                                    t.c("info-tint"),
                                    t.c("info"),
                                ))
                            }),
                    )
                    .when(!copy_text.is_empty(), |el| {
                        el.child(
                            chip_btn(("live-bot-copy-agent", ei), t.tr("Copy", "复制"), false, t)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.copy_live_bot_text(copy_text.clone(), cx);
                                })),
                        )
                    }),
            )
            .child(body)
    }

    fn render_error_entry(
        &self,
        ei: usize,
        entry: &LiveTranscriptEntry,
        cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let heading: SharedString = entry
            .title
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| t.tr("Turn failed", "本轮执行出错").to_string())
            .into();
        let detail_text = entry
            .detail
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| (!entry.text.trim().is_empty()).then_some(entry.text.as_str()))
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| {
                t.tr(
                    "The turn ended with an error. Check host status and retry.",
                    "本轮执行出错，请核对主机状态后重试。",
                )
                .to_string()
            });
        let copy_text = format!("{heading}\n{detail_text}");

        col()
            .id(("live-bot-entry", ei))
            .p(px(10.0))
            .gap(px(5.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(t.c("danger-border"))
            .bg(t.c("danger-tint"))
            .child(
                row()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(6.0))
                            .child(icon("Alert02Icon", 13.5, t.c("danger")))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("danger"))
                                    .child(heading),
                            )
                            .when_some(
                                entry.cause.as_deref().filter(|s| !s.is_empty()),
                                |el, cause| {
                                    el.child(pill_badge(
                                        cause.to_string(),
                                        t.c("bg-surface"),
                                        t.c("danger"),
                                    ))
                                },
                            ),
                    )
                    .child(
                        chip_btn(("live-bot-copy-err", ei), t.tr("Copy", "复制"), false, t)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.copy_live_bot_text(copy_text.clone(), cx);
                            })),
                    ),
            )
            .child(
                div()
                    .whitespace_normal()
                    .text_size(px(12.0))
                    .line_height(px(18.0))
                    .text_color(t.c("danger"))
                    .child(detail_text),
            )
    }

    fn render_tool_entry(
        &self,
        bot_id: &str,
        session_id: &str,
        ei: usize,
        entry: &LiveTranscriptEntry,
        cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let has_perm = entry.permission.is_some();
        let expanded = has_perm
            || !entry.diffs.is_empty()
            || self.live_bots.expanded_tool_ids.contains(&entry.id);
        let toggle_id = entry.id.clone();
        let title = entry
            .title
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(if entry.text.is_empty() {
                "Tool"
            } else {
                entry.text.as_str()
            })
            .to_string();

        let mut card = col()
            .id(("live-bot-entry", ei))
            .p(px(10.0))
            .gap(px(6.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(if has_perm {
                t.c("warning")
            } else {
                t.c("border-subtle")
            })
            .bg(if has_perm {
                t.c("warning-tint")
            } else {
                t.c("bg-subtle")
            })
            .child(
                row()
                    .id(("live-bot-tool-toggle", ei))
                    .justify_between()
                    .flex_wrap()
                    .gap(px(6.0))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.live_bots.expanded_tool_ids.remove(&toggle_id) {
                            this.live_bots.expanded_tool_ids.insert(toggle_id.clone());
                        }
                        cx.notify();
                    }))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .flex_wrap()
                            .gap(px(6.0))
                            .child(icon("Wrench01Icon", 12.5, t.c("text-secondary")))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(title),
                            )
                            .when_some(entry.tool_kind.as_deref(), |el, kind| {
                                el.child(pill_badge(
                                    kind.to_string(),
                                    t.c("bg-surface"),
                                    t.c("text-tertiary"),
                                ))
                            })
                            .when_some(entry.status.as_deref(), |el, st| {
                                el.child(pill_badge(
                                    st.to_string(),
                                    t.c("bg-surface"),
                                    t.c("text-secondary"),
                                ))
                            })
                            .when_some(entry.permission_outcome.as_deref(), |el, out| {
                                el.child(pill_badge(out.to_string(), t.c("info-tint"), t.c("info")))
                            }),
                    )
                    .child(icon(
                        if expanded {
                            "ArrowUp01Icon"
                        } else {
                            "ArrowDown01Icon"
                        },
                        12.0,
                        t.c("text-tertiary"),
                    )),
            );

        if expanded {
            if let Some(detail) = entry.detail.as_deref().filter(|s| !s.trim().is_empty()) {
                card = card.child(
                    div()
                        .whitespace_normal()
                        .text_size(px(11.5))
                        .text_color(t.c("text-secondary"))
                        .child(detail.to_string()),
                );
            }
            if !entry.locations.is_empty() {
                let mut loc_row = row().flex_wrap().gap(px(5.0));
                for loc in &entry.locations {
                    loc_row = loc_row.child(pill_badge(
                        loc.clone(),
                        t.c("bg-surface"),
                        t.c("text-secondary"),
                    ));
                }
                card = card.child(loc_row);
            }
            if !entry.diffs.is_empty() {
                let mut diff_row = row().flex_wrap().gap(px(6.0));
                for (di, diff) in entry.diffs.iter().enumerate() {
                    let preview = BotDiffPreview {
                        entry_id: entry.id.clone(),
                        path: diff.path.clone(),
                        added: diff.added,
                        removed: diff.removed,
                        patch: diff.patch.clone(),
                    };
                    let selected = self
                        .live_bots
                        .diff_preview
                        .as_ref()
                        .is_some_and(|p| p.entry_id == entry.id && p.path == diff.path);
                    let label = format!("{} (+{} -{})", diff.path, diff.added, diff.removed);
                    diff_row = diff_row.child(
                        chip_btn(("live-bot-tool-diff", ei * 16 + di), label, selected, t)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.live_bots.diff_preview = Some(preview.clone());
                                cx.notify();
                            })),
                    );
                }
                card = card.child(diff_row);
            }
            if let Some(summary) = entry
                .output_summary
                .as_deref()
                .filter(|s| !s.trim().is_empty())
            {
                card = card.child(
                    div()
                        .w_full()
                        .px(px(8.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .bg(t.c("bg-app"))
                        .font_family("JetBrains Mono")
                        .text_size(px(11.0))
                        .line_height(px(16.0))
                        .text_color(t.c("text-secondary"))
                        .whitespace_normal()
                        .child(summary.to_string()),
                );
            }
            if let Some(perm) = &entry.permission {
                card = card.child(self.render_live_permission_block(
                    bot_id,
                    session_id,
                    ei * 16,
                    perm,
                    cx,
                ));
            }
        }

        card
    }

    fn render_live_permission_block(
        &self,
        bot_id: &str,
        session_id: &str,
        id_base: usize,
        perm: &LiveTranscriptPermission,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mut btns = row().flex_wrap().gap(px(6.0));
        for (oi, opt) in perm.options.iter().enumerate() {
            let bid = bot_id.to_string();
            let sid = session_id.to_string();
            let req_id = perm.request_id.clone();
            let opt_id = opt.id.clone();
            let is_reject = opt.kind.starts_with("reject");
            let primary = opt.preferred && !is_reject;
            let label: SharedString = match opt.description.as_deref().filter(|s| !s.is_empty()) {
                Some(desc) => format!("{} ({desc})", opt.name).into(),
                None => opt.name.clone().into(),
            };
            btns = btns.child(
                action_btn(("live-bot-perm-opt", id_base + oi), None, label, primary, t)
                    .when(is_reject, |el| el.text_color(t.c("danger")))
                    .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.respond_live_bot_permission(
                            bid.clone(),
                            sid.clone(),
                            req_id.clone(),
                            opt_id.clone(),
                            cx,
                        );
                    })),
            );
        }

        col()
            .w_full()
            .p(px(8.0))
            .gap(px(6.0))
            .rounded(px(7.0))
            .border_1()
            .border_color(if perm.risky {
                t.c("warning")
            } else {
                t.c("border-default")
            })
            .bg(t.c("bg-surface"))
            .child(
                row()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(icon("Shield01Icon", 13.0, t.c("warning")))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Permission required", "需要你的审批")),
                    )
                    .when_some(perm.risk.as_deref(), |el, risk| {
                        el.child(pill_badge(
                            risk.to_string(),
                            if risk == "destructive" {
                                t.c("danger-tint")
                            } else {
                                t.c("warning-tint")
                            },
                            if risk == "destructive" {
                                t.c("danger")
                            } else {
                                t.c("warning")
                            },
                        ))
                    }),
            )
            .when_some(perm.reason.as_deref().filter(|s| !s.is_empty()), |el, r| {
                el.child(
                    div()
                        .whitespace_normal()
                        .text_size(px(11.5))
                        .text_color(t.c("text-secondary"))
                        .child(r.to_string()),
                )
            })
            .child(btns)
    }

    fn render_delivery_entry(
        &self,
        bot_id: &str,
        ei: usize,
        entry: &LiveTranscriptEntry,
        cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let title = entry
            .title
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("Delivery")
            .to_string();
        let mut meta = row()
            .flex_wrap()
            .gap(px(6.0))
            .child(icon("GitBranchIcon", 13.0, t.c("info")))
            .child(
                div()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-primary"))
                    .child(title),
            );
        if let Some(proj) = entry.project_name.as_deref().filter(|s| !s.is_empty()) {
            meta = meta.child(pill_badge(
                proj.to_string(),
                t.c("bg-subtle"),
                t.c("text-secondary"),
            ));
        }
        if let Some(branch) = entry.branch.as_deref().filter(|s| !s.is_empty()) {
            meta = meta.child(pill_badge(
                branch.to_string(),
                t.c("info-tint"),
                t.c("info"),
            ));
        }
        if let Some(d) = &entry.delivery {
            if let (Some(added), Some(removed)) = (d.added, d.removed) {
                meta = meta.child(pill_badge(
                    format!("+{added} -{removed}"),
                    t.c("bg-subtle"),
                    t.c("text-secondary"),
                ));
            }
            if let Some(files) = d.files {
                meta = meta.child(pill_badge(
                    if t.zh {
                        format!("{files} 个文件")
                    } else {
                        format!("{files} files")
                    },
                    t.c("bg-subtle"),
                    t.c("text-tertiary"),
                ));
            }
            if let Some(base) = d.base.as_deref().filter(|s| !s.is_empty()) {
                meta = meta.child(pill_badge(
                    format!("→ {base}"),
                    t.c("bg-subtle"),
                    t.c("text-tertiary"),
                ));
            }
            if let Some(choice) = d.choice.as_deref().filter(|s| !s.is_empty()) {
                meta = meta.child(pill_badge(
                    choice.to_string(),
                    t.c("success-tint"),
                    t.c("success"),
                ));
            } else if d.held {
                meta = meta.child(pill_badge(
                    t.tr("Held", "已暂留"),
                    t.c("warning-tint"),
                    t.c("warning"),
                ));
            } else if d.stopped {
                meta = meta.child(pill_badge(
                    t.tr("Stopped", "已停止"),
                    t.c("danger-tint"),
                    t.c("danger"),
                ));
            } else if d.passed {
                meta = meta.child(pill_badge(
                    t.tr("Passed", "已通过"),
                    t.c("success-tint"),
                    t.c("success"),
                ));
            }
        }

        let mut card = col()
            .id(("live-bot-entry", ei))
            .p(px(11.0))
            .gap(px(7.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(t.c("border-default"))
            .bg(t.c("bg-surface"))
            .child(
                row()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(meta)
                    .when_some(entry.session_id.clone(), |el, sid| {
                        el.child(
                            action_btn(
                                ("live-bot-deliv-open", ei),
                                Some("ArrowUpRight01Icon"),
                                t.tr("Open session", "打开会话"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.open_live_bot_session_in_thread(&sid, window, cx);
                                },
                            )),
                        )
                    }),
            );

        if let Some(d) = &entry.delivery {
            if !d.summary.is_empty() {
                card = card.child(
                    div()
                        .whitespace_normal()
                        .text_size(px(12.0))
                        .line_height(px(18.0))
                        .text_color(t.c("text-secondary"))
                        .child(d.summary.clone()),
                );
            }
            if let Some(rule) = d.rule.as_deref().filter(|s| !s.is_empty()) {
                card = card.child(
                    div()
                        .whitespace_normal()
                        .text_size(px(11.0))
                        .text_color(t.c("text-tertiary"))
                        .child(rule.to_string()),
                );
            }
            if !d.checks.is_empty() {
                let mut checks_row = row().flex_wrap().gap(px(5.0));
                for chk in &d.checks {
                    let label = match chk.count {
                        Some(n) => format!("{} ({n})", chk.name),
                        None => chk.name.clone(),
                    };
                    checks_row = checks_row.child(pill_badge(
                        label,
                        if chk.ok {
                            t.c("success-tint")
                        } else {
                            t.c("danger-tint")
                        },
                        if chk.ok {
                            t.c("success")
                        } else {
                            t.c("danger")
                        },
                    ));
                }
                card = card.child(checks_row);
            }
            if !d.steps.is_empty() {
                let mut steps_row = row().flex_wrap().gap(px(5.0));
                for step in &d.steps {
                    let label = match (step.pr, step.into.as_deref()) {
                        (Some(pr), _) => format!("{} #{} · {}", step.kind, pr, step.state),
                        (None, Some(into)) => format!("{} → {} · {}", step.kind, into, step.state),
                        _ => format!("{} · {}", step.kind, step.state),
                    };
                    steps_row =
                        steps_row.child(pill_badge(label, t.c("bg-subtle"), t.c("text-secondary")));
                }
                card = card.child(steps_row);
            }
            if let Some(req_id) = entry.request_id.as_deref()
                && d.choice.is_none()
                && !d.stopped
                && !d.empty
            {
                let mut act_row = row().flex_wrap().gap(px(6.0));
                let actions: &[(&'static str, &'static str, &'static str, bool, bool)] = if d.held {
                    &[
                        ("continue", "Continue", "继续交付", true, false),
                        ("merge", "Merge", "合并", false, false),
                        ("push_pr", "Push & PR", "推送并建 PR", false, false),
                        ("discard", "Discard", "丢弃", false, true),
                    ]
                } else {
                    &[
                        ("merge", "Merge", "合并", true, false),
                        ("push_pr", "Push & PR", "推送并建 PR", false, false),
                        ("hold", "Hold", "暂留", false, false),
                        ("discard", "Discard", "丢弃", false, true),
                    ]
                };
                for (ai, &(act, en, zh, primary, danger)) in actions.iter().enumerate() {
                    let bid = bot_id.to_string();
                    let rid = req_id.to_string();
                    act_row = act_row.child(
                        action_btn(
                            ("live-bot-deliv-act", ei * 8 + ai),
                            None,
                            t.tr(en, zh),
                            primary,
                            t,
                        )
                        .when(danger, |el| el.text_color(t.c("danger")))
                        .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.answer_live_bot_delivery(bid.clone(), rid.clone(), act, cx);
                        })),
                    );
                }
                card = card.child(act_row);
            }
        }

        card
    }

    fn render_grant_ask_entry(
        &self,
        bot_id: &str,
        session_id: &str,
        ei: usize,
        entry: &LiveTranscriptEntry,
        cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let Some(ask) = &entry.grant_ask else {
            return self.render_notice_entry(ei, entry, cx);
        };
        let pending = ask.outcome.is_none();
        let kind_label = match ask.ask_kind.as_str() {
            "ssh" => t.tr("SSH access request", "SSH 权限申请"),
            "handoff" => t.tr("Bot handoff request", "Bot 交接请求"),
            _ => t.tr("Access request", "访问权限申请"),
        };

        let mut card = col()
            .id(("live-bot-entry", ei))
            .p(px(11.0))
            .gap(px(6.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(if pending {
                t.c("warning")
            } else {
                t.c("border-subtle")
            })
            .bg(if pending {
                t.c("warning-tint")
            } else {
                t.c("bg-subtle")
            })
            .child(
                row()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(icon("Shield01Icon", 13.5, t.c("warning")))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(format!("{kind_label} · {}", ask.target_name)),
                    )
                    .child(pill_badge(
                        grant_level_label(&ask.level, t),
                        t.c("bg-surface"),
                        t.c("text-secondary"),
                    ))
                    .when(!ask.host_name.is_empty(), |el| {
                        el.child(pill_badge(
                            ask.host_name.clone(),
                            t.c("bg-surface"),
                            t.c("text-tertiary"),
                        ))
                    })
                    .when_some(
                        ask.handoff_handle.as_deref().filter(|s| !s.is_empty()),
                        |el, h| {
                            el.child(pill_badge(format!("@{h}"), t.c("info-tint"), t.c("info")))
                        },
                    )
                    .when_some(
                        ask.current
                            .as_deref()
                            .filter(|s| !s.is_empty() && *s != "none"),
                        |el, cur| {
                            el.child(pill_badge(
                                format!("current: {cur}"),
                                t.c("bg-surface"),
                                t.c("text-tertiary"),
                            ))
                        },
                    )
                    .when_some(
                        ask.existing_folder_grant_level
                            .as_deref()
                            .filter(|s| !s.is_empty()),
                        |el, lvl| {
                            el.child(pill_badge(
                                format!("folder: {}", grant_level_label(lvl, t)),
                                t.c("bg-surface"),
                                t.c("text-tertiary"),
                            ))
                        },
                    )
                    .when(ask.production, |el| {
                        el.child(pill_badge(
                            t.tr("Production", "生产环境"),
                            t.c("danger-tint"),
                            t.c("danger"),
                        ))
                    })
                    .when_some(ask.outcome.as_deref(), |el, out| {
                        el.child(pill_badge(out.to_string(), t.c("info-tint"), t.c("info")))
                    }),
            );

        if !ask.reason.is_empty() {
            card = card.child(
                div()
                    .whitespace_normal()
                    .text_size(px(12.0))
                    .text_color(t.c("text-secondary"))
                    .child(ask.reason.clone()),
            );
        }

        if pending {
            let fallback = GrantDraft::new(ask);
            let draft = self
                .live_bots
                .grant_drafts
                .get(&entry.id)
                .unwrap_or(&fallback);
            if ask.needs_scope_selection {
                if !ask.unregister_project_only {
                    let id = entry.id.clone();
                    card = card.child(
                        row().child(
                            chip_btn(
                                ("bot-ask-whole", ei),
                                t.tr("Whole computer", "整台电脑"),
                                draft.whole,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if let Some(draft) = this.live_bots.grant_drafts.get_mut(&id) {
                                        draft.whole = !draft.whole;
                                        cx.notify();
                                    }
                                },
                            )),
                        ),
                    );
                }
                if !draft.whole && !ask.available_projects.is_empty() {
                    let count = ask.available_projects.len();
                    let id = entry.id.clone();
                    card = card.child(
                        gpui::uniform_list(
                            ("bot-ask-projects", ei),
                            count,
                            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                                let Some(ask) = this
                                    .live_bots
                                    .history_entries
                                    .iter()
                                    .find(|entry| entry.id == id)
                                    .and_then(|entry| entry.grant_ask.as_ref())
                                else {
                                    return Vec::new();
                                };
                                let draft = this.live_bots.grant_drafts.get(&id);
                                range
                                    .filter_map(|ix| {
                                        let project = ask.available_projects.get(ix)?;
                                        let selected =
                                            draft.is_some_and(|d| d.projects.contains(&ix));
                                        let entry_id = id.clone();
                                        Some(
                                            row()
                                                .id(("bot-ask-project", ix))
                                                .w_full()
                                                .h(px(30.))
                                                .gap(px(6.))
                                                .px(px(5.))
                                                .rounded(px(5.))
                                                .cursor_pointer()
                                                .hover(move |s| s.bg(t.c("bg-hover")))
                                                .when(selected, |r| r.bg(t.c("info-tint")))
                                                .child(icon(
                                                    if selected {
                                                        "CheckmarkSquare02Icon"
                                                    } else {
                                                        "SquareIcon"
                                                    },
                                                    14.,
                                                    t.c("text-secondary"),
                                                ))
                                                .child(
                                                    div()
                                                        .text_size(px(12.))
                                                        .text_color(t.c("text-primary"))
                                                        .child(project.name.clone()),
                                                )
                                                .when(project.existing, |r| {
                                                    r.child(pill_badge(
                                                        t.tr("Existing", "已授权"),
                                                        t.c("bg-subtle"),
                                                        t.c("text-secondary"),
                                                    ))
                                                })
                                                .child(
                                                    div()
                                                        .min_w(px(0.))
                                                        .truncate()
                                                        .text_size(px(11.))
                                                        .text_color(t.c("text-tertiary"))
                                                        .child(project.path.clone()),
                                                )
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if let Some(draft) = this
                                                        .live_bots
                                                        .grant_drafts
                                                        .get_mut(&entry_id)
                                                    {
                                                        if !draft.projects.remove(&ix) {
                                                            draft.projects.insert(ix);
                                                        }
                                                        cx.notify();
                                                    }
                                                })),
                                        )
                                    })
                                    .collect()
                            }),
                        )
                        .w_full()
                        .h(px(30. * count.min(6) as f32)),
                    );
                }
                if !draft.whole && draft.projects.is_empty() {
                    card = card.child(
                        div()
                            .text_size(px(11.))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr("Select the projects to include.", "请选择要处理的项目。")),
                    );
                }
            }
            if ask.ask_kind == "target" && ask.level != "read" && !ask.unregister_project_only {
                let mut levels = row().gap(px(5.));
                for (read_only, label) in
                    [(true, t.tr("Read", "读取")), (false, t.tr("Write", "写入"))]
                {
                    let id = entry.id.clone();
                    levels = levels.child(
                        chip_btn(
                            ("bot-ask-level", ei * 2 + usize::from(read_only)),
                            label,
                            draft.read_only == read_only,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(draft) = this.live_bots.grant_drafts.get_mut(&id) {
                                draft.read_only = read_only;
                                cx.notify();
                            }
                        })),
                    );
                }
                card = card.child(levels);
            }
            let mut btns = row().flex_wrap().gap(px(6.0));
            let choices: &[(&'static str, &'static str, &'static str, bool, bool)] =
                if ask.register_project_only || ask.unregister_project_only {
                    &[
                        ("allow_permanent", "Confirm", "确认", true, false),
                        ("decline", "Decline", "拒绝", false, true),
                    ]
                } else if ask.ask_kind == "handoff" {
                    &[
                        ("allow_once", "Allow handoff", "允许交接", true, false),
                        ("decline", "Decline", "拒绝", false, true),
                    ]
                } else if draft.whole {
                    &[
                        (
                            "allow_once",
                            "All projects once",
                            "所有项目仅本次",
                            true,
                            false,
                        ),
                        (
                            "allow_permanent",
                            "Always allow all projects",
                            "始终允许所有项目",
                            false,
                            false,
                        ),
                        ("decline", "Decline", "拒绝", false, true),
                    ]
                } else {
                    &[
                        ("allow_once", "Allow once", "仅此次允许", true, false),
                        ("allow_permanent", "Always allow", "始终允许", false, false),
                        ("decline", "Decline", "拒绝", false, true),
                    ]
                };
            for (ci, &(decision, en, zh, primary, danger)) in choices.iter().enumerate() {
                let bid = bot_id.to_string();
                let sid = session_id.to_string();
                let eid = entry.id.clone();
                let ask_kind = ask.ask_kind.clone();
                let lvl = (ask.ask_kind == "target"
                    && decision != "decline"
                    && !ask.unregister_project_only)
                    .then(|| if draft.read_only { "read" } else { "full" }.to_owned());
                let reg = ask.register_project_only;
                let unreg = ask.unregister_project_only;
                let mode = if decision == "decline" {
                    None
                } else {
                    draft.mode(ask)
                };
                let indices = if mode == Some("selected_projects") {
                    draft.projects.iter().copied().collect::<Vec<_>>()
                } else {
                    Vec::new()
                };
                let disabled = self.live_bots.is_mutating()
                    || (mode == Some("selected_projects") && indices.is_empty());
                btns = btns.child(
                    action_btn(
                        ("live-bot-ask-act", ei * 8 + ci),
                        None,
                        t.tr(en, zh),
                        primary,
                        t,
                    )
                    .when(danger, |el| el.text_color(t.c("danger")))
                    .when(disabled, |el| el.opacity(0.55))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if disabled {
                            return;
                        }
                        this.answer_live_bot_grant_ask_with_mode(
                            bid.clone(),
                            sid.clone(),
                            eid.clone(),
                            ask_kind.clone(),
                            decision,
                            lvl.clone(),
                            reg,
                            unreg,
                            mode,
                            &indices,
                            cx,
                        );
                    })),
                );
            }
            card = card.child(btns);
        }

        card
    }

    fn render_work_request_entry(
        &self,
        bot_id: &str,
        ei: usize,
        entry: &LiveTranscriptEntry,
        cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let has_perm = entry.permission.is_some();
        let title = entry
            .title
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("Work approval")
            .to_string();
        let mut card = col()
            .id(("live-bot-entry", ei))
            .p(px(10.0))
            .gap(px(6.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(if has_perm {
                t.c("warning")
            } else {
                t.c("border-subtle")
            })
            .bg(if has_perm {
                t.c("warning-tint")
            } else {
                t.c("bg-subtle")
            })
            .child(
                row()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(6.0))
                            .child(icon("Shield01Icon", 13.0, t.c("warning")))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(title),
                            )
                            .when_some(entry.status.as_deref(), |el, st| {
                                el.child(pill_badge(
                                    st.to_string(),
                                    t.c("bg-surface"),
                                    t.c("text-secondary"),
                                ))
                            }),
                    )
                    .when_some(entry.session_id.clone(), |el, sid| {
                        el.child(
                            action_btn(
                                ("live-bot-wr-open", ei),
                                Some("ArrowUpRight01Icon"),
                                t.tr("Open session", "打开会话"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.open_live_bot_session_in_thread(&sid, window, cx);
                                },
                            )),
                        )
                    }),
            );
        if let Some(detail) = entry.detail.as_deref().filter(|s| !s.is_empty()) {
            card = card.child(
                div()
                    .whitespace_normal()
                    .text_size(px(11.5))
                    .text_color(t.c("text-secondary"))
                    .child(detail.to_string()),
            );
        }
        if let (Some(perm), Some(work_sid)) = (&entry.permission, entry.session_id.as_deref()) {
            card = card.child(self.render_live_permission_block(
                bot_id,
                work_sid,
                ei * 16 + 8,
                perm,
                cx,
            ));
        }
        card
    }

    fn render_dispatch_entry(
        &self,
        ei: usize,
        entry: &LiveTranscriptEntry,
        cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let title = entry
            .title
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&entry.text)
            .to_string();
        col()
            .id(("live-bot-entry", ei))
            .p(px(10.0))
            .gap(px(5.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-surface"))
            .child(
                row()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(6.0))
                            .child(icon("GitBranchIcon", 12.5, t.c("info")))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(title),
                            )
                            .when_some(
                                entry.project_name.as_deref().filter(|s| !s.is_empty()),
                                |el, p| {
                                    el.child(pill_badge(
                                        p.to_string(),
                                        t.c("bg-subtle"),
                                        t.c("text-secondary"),
                                    ))
                                },
                            )
                            .when_some(entry.status.as_deref(), |el, st| {
                                el.child(pill_badge(
                                    session_status_label(st, t),
                                    t.c("info-tint"),
                                    t.c("info"),
                                ))
                            }),
                    )
                    .when_some(entry.session_id.clone(), |el, sid| {
                        el.child(
                            action_btn(
                                ("live-bot-disp-open", ei),
                                Some("ArrowUpRight01Icon"),
                                t.tr("Open session", "打开会话"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.open_live_bot_session_in_thread(&sid, window, cx);
                                },
                            )),
                        )
                    }),
            )
    }

    fn render_handoff_entry(
        &self,
        ei: usize,
        entry: &LiveTranscriptEntry,
        _cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let who = match (
            entry.handoff_bot_name.as_deref(),
            entry.handoff_bot_handle.as_deref(),
        ) {
            (Some(n), Some(h)) if !h.is_empty() => format!("{n} (@{h})"),
            (Some(n), _) => n.to_string(),
            _ => t.tr("Bot handoff", "Bot 交接").to_string(),
        };
        col()
            .id(("live-bot-entry", ei))
            .p(px(10.0))
            .gap(px(4.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-subtle"))
            .child(
                row()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(pill_badge(
                        t.tr("Handoff", "交接"),
                        t.c("info-tint"),
                        t.c("info"),
                    ))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(who),
                    )
                    .when_some(entry.status.as_deref(), |el, st| {
                        el.child(pill_badge(
                            st.to_string(),
                            t.c("bg-surface"),
                            t.c("text-secondary"),
                        ))
                    }),
            )
            .when(!entry.text.is_empty(), |el| {
                el.child(
                    div()
                        .whitespace_normal()
                        .text_size(px(12.0))
                        .text_color(t.c("text-secondary"))
                        .child(entry.text.clone()),
                )
            })
    }

    fn render_receipt_entry(
        &self,
        ei: usize,
        entry: &LiveTranscriptEntry,
        cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let mut jobs_col = col().gap(px(5.0));
        for (ji, job) in entry.jobs.iter().enumerate() {
            jobs_col = jobs_col.child(
                row()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(t.c("text-primary"))
                                    .child(job.title.clone()),
                            )
                            .when(!job.project_name.is_empty(), |el| {
                                el.child(pill_badge(
                                    job.project_name.clone(),
                                    t.c("bg-surface"),
                                    t.c("text-secondary"),
                                ))
                            })
                            .when(!job.status.is_empty(), |el| {
                                el.child(pill_badge(
                                    job.status.clone(),
                                    t.c("bg-surface"),
                                    t.c("text-tertiary"),
                                ))
                            }),
                    )
                    .when_some(job.session_id.clone(), |el, sid| {
                        el.child(
                            action_btn(
                                ("live-bot-rcpt-open", ei * 16 + ji),
                                Some("ArrowUpRight01Icon"),
                                t.tr("Open", "打开"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.open_live_bot_session_in_thread(&sid, window, cx);
                                },
                            )),
                        )
                    }),
            );
        }

        col()
            .id(("live-bot-entry", ei))
            .p(px(10.0))
            .gap(px(6.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-subtle"))
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-tertiary"))
                    .child(
                        entry
                            .title
                            .clone()
                            .unwrap_or_else(|| t.tr("Work receipt", "工作回执").to_string()),
                    ),
            )
            .child(jobs_col)
    }

    fn render_bot_change_entry(
        &self,
        bot_id: &str,
        session_id: &str,
        ei: usize,
        entry: &LiveTranscriptEntry,
        cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let Some(chg) = &entry.bot_change else {
            return self.render_notice_entry(ei, entry, cx);
        };
        let pending = chg.outcome.is_none();
        let mut card = col()
            .id(("live-bot-entry", ei))
            .p(px(11.0))
            .gap(px(6.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(if pending {
                t.c("warning")
            } else {
                t.c("border-subtle")
            })
            .bg(if pending {
                t.c("warning-tint")
            } else {
                t.c("bg-subtle")
            })
            .child(
                row()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(pill_badge(
                        format!("bot:{}", chg.op),
                        t.c("info-tint"),
                        t.c("info"),
                    ))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(chg.bot_name.clone()),
                    )
                    .when_some(chg.handle.as_deref(), |el, h| {
                        el.child(pill_badge(
                            format!("@{h}"),
                            t.c("bg-surface"),
                            t.c("text-tertiary"),
                        ))
                    })
                    .when_some(chg.outcome.as_deref(), |el, out| {
                        el.child(pill_badge(out.to_string(), t.c("info-tint"), t.c("info")))
                    }),
            );
        if let Some(summary) = chg.summary.as_deref().filter(|s| !s.is_empty()) {
            card = card.child(
                div()
                    .whitespace_normal()
                    .text_size(px(12.0))
                    .text_color(t.c("text-secondary"))
                    .child(summary.to_string()),
            );
        }
        if pending {
            if chg.op == "create" {
                let bot = bot_id.to_owned();
                let session = session_id.to_owned();
                let id = entry.id.clone();
                card = card.child(
                    action_btn(
                        ("bot-edit-proposal", ei),
                        Some("PencilEdit02Icon"),
                        t.tr("Edit before creating", "编辑后创建"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.edit_live_bot_change_proposal(
                            bot.clone(),
                            session.clone(),
                            id.clone(),
                            cx,
                        )
                    })),
                );
            }
            let bid_c = bot_id.to_string();
            let sid_c = session_id.to_string();
            let eid_c = entry.id.clone();
            let keep = (chg.op == "delete").then_some(true);
            let bid_d = bot_id.to_string();
            let sid_d = session_id.to_string();
            let eid_d = entry.id.clone();
            card = card.child(
                row()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(
                        action_btn(
                            ("live-bot-chg-confirm", ei),
                            Some("Tick02Icon"),
                            t.tr("Confirm", "确认执行"),
                            true,
                            t,
                        )
                        .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.answer_live_bot_change(
                                bid_c.clone(),
                                sid_c.clone(),
                                eid_c.clone(),
                                "confirm",
                                keep,
                                cx,
                            );
                        })),
                    )
                    .child(
                        action_btn(
                            ("live-bot-chg-decline", ei),
                            Some("Cancel01Icon"),
                            t.tr("Decline", "拒绝"),
                            false,
                            t,
                        )
                        .text_color(t.c("danger"))
                        .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.answer_live_bot_change(
                                bid_d.clone(),
                                sid_d.clone(),
                                eid_d.clone(),
                                "decline",
                                None,
                                cx,
                            );
                        })),
                    ),
            );
        }
        card
    }

    fn render_notice_entry(
        &self,
        ei: usize,
        entry: &LiveTranscriptEntry,
        _cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let text = entry
            .detail
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&entry.text)
            .to_string();
        col()
            .id(("live-bot-entry", ei))
            .p(px(10.0))
            .gap(px(4.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("warning-tint"))
            .child(
                row()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-tertiary"))
                            .child(
                                entry
                                    .title
                                    .clone()
                                    .unwrap_or_else(|| t.tr("Notice", "提示").to_string()),
                            ),
                    )
                    .when_some(entry.status.as_deref(), |el, st| {
                        el.child(pill_badge(
                            st.to_string(),
                            t.c("bg-surface"),
                            t.c("text-tertiary"),
                        ))
                    }),
            )
            .child(
                div()
                    .whitespace_normal()
                    .text_size(px(12.0))
                    .line_height(px(18.0))
                    .text_color(t.c("text-secondary"))
                    .child(text),
            )
    }
}
