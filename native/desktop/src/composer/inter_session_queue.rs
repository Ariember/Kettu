//! Read-only inter-session waiting queue strip (`pendingInterSession`) rendered above the
//! composer, separate from the user's editable prompt queue. Mirrors upstream
//! `features/session/inter-session-queue.tsx`.

use crate::{
    Workbench,
    ui::{self, col, icon, row},
};
use gpui::{AnyElement, Context, FontWeight, ScrollHandle, div, prelude::*, px};
use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PendingInterSessionItem {
    pub(crate) order: u32,
    #[serde(default)]
    pub(crate) summary: String,
    #[serde(default)]
    pub(crate) enqueued_at: i64,
    #[serde(default)]
    pub(crate) source_label: Option<String>,
    #[serde(default)]
    pub(crate) source_host_name: Option<String>,
}

impl PendingInterSessionItem {
    pub(crate) fn formatted_source(&self) -> Option<String> {
        let label = self
            .source_label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let host = self
            .source_host_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        match (host, label) {
            (Some(h), Some(l)) => Some(format!("{h} · {l}")),
            (None, Some(l)) => Some(l.to_owned()),
            (Some(h), None) => Some(h.to_owned()),
            (None, None) => None,
        }
    }

    pub(crate) fn formatted_time(&self) -> Option<String> {
        if self.enqueued_at <= 0 {
            return None;
        }
        let secs = self.enqueued_at / 1000;
        let dt = time::OffsetDateTime::from_unix_timestamp(secs).ok()?;
        Some(format!("{:02}:{:02}", dt.hour(), dt.minute()))
    }
}

#[derive(Default)]
pub(crate) struct InterSessionQueueState {
    pub(crate) items: Vec<PendingInterSessionItem>,
    pub(crate) expanded: bool,
    scroll: ScrollHandle,
}

impl InterSessionQueueState {
    pub(crate) fn replace(&mut self, items: Vec<PendingInterSessionItem>) {
        self.items = items;
        if self.items.is_empty() {
            self.expanded = false;
        }
    }

    pub(crate) fn collapsed_height(&self) -> f32 {
        if self.items.is_empty() { 0. } else { 40. }
    }

    pub(crate) fn toggle(&mut self) {
        if !self.items.is_empty() {
            self.expanded = !self.expanded;
        }
    }
}

impl Workbench {
    pub(super) fn inter_session_queue_tray(
        &self,
        index: usize,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let session = self.sessions.get(index)?;
        let queue = &session.inter_session_queue;
        let count = queue.items.len();
        let first = queue.items.first()?;
        let t = self.theme;
        let running = session.running || session.waiting;
        let header_count = if t.zh {
            format!("{count} 条待执行任务")
        } else if count == 1 {
            "1 waiting task".to_owned()
        } else {
            format!("{count} waiting tasks")
        };

        let first_summary = if first.summary.trim().is_empty() {
            t.tr(
                "Incoming task from another session",
                "来自其他会话的待处理任务",
            )
            .to_owned()
        } else {
            first.summary.clone()
        };

        if !queue.expanded {
            let toggle_text = if count > 1 {
                t.tr("Show all", "展开全部")
            } else {
                t.tr("Details", "详情")
            };
            let source = first.formatted_source();
            return Some(
                div()
                    .w_full()
                    .px(px(6.))
                    .pt(px(4.))
                    .child(
                        row()
                            .id(("inter-session-queue-trigger", index))
                            .role(gpui::Role::Button)
                            .aria_label(header_count.clone())
                            .w_full()
                            .min_h(px(34.))
                            .px(px(10.))
                            .py(px(6.))
                            .gap(px(8.))
                            .rounded(px(9.))
                            .border_1()
                            .border_color(t.c("border-subtle"))
                            .bg(t.c("bg-subtle"))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("shell-hover")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(sess) = this.sessions.get_mut(index) {
                                    sess.inter_session_queue.toggle();
                                    cx.notify();
                                }
                            }))
                            .child(icon("Clock01Icon", 14., t.c("shell-muted")))
                            .child(
                                row()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(t.ui - 1.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("shell-ink"))
                                            .child(header_count),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(t.ui - 1.))
                                            .text_color(t.c("shell-faint"))
                                            .child("·"),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(t.ui - 1.))
                                            .text_color(t.c("shell-muted"))
                                            .child(format!("#{} {first_summary}", first.order)),
                                    )
                                    .when(width >= 480. && source.is_some(), |el| {
                                        el.child(
                                            div()
                                                .max_w(px(140.))
                                                .truncate()
                                                .px(px(6.))
                                                .py(px(1.))
                                                .rounded(px(999.))
                                                .bg(t.c("bg-surface"))
                                                .text_size(px(t.ui - 2.))
                                                .text_color(t.c("shell-faint"))
                                                .child(source.clone().unwrap_or_default()),
                                        )
                                    }),
                            )
                            .child(
                                row()
                                    .flex_shrink_0()
                                    .gap(px(3.))
                                    .text_size(px(t.ui - 1.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(toggle_text)
                                    .child(icon("ArrowUp01Icon", 12., t.c("shell-faint"))),
                            ),
                    )
                    .into_any_element(),
            );
        }

        let note = if running {
            t.tr(
                "Running current turn; queued tasks follow in order",
                "当前回合运行中，待执行任务将按序处理",
            )
        } else {
            t.tr(
                "Queued tasks from Bots or other sessions",
                "来自 Bot 或其他会话的排队任务",
            )
        };

        let mut list = col().p(px(6.)).gap(px(4.)).min_w_0();
        for (i, item) in queue.items.iter().enumerate() {
            let summary = if item.summary.trim().is_empty() {
                t.tr(
                    "Incoming task from another session",
                    "来自其他会话的待处理任务",
                )
                .to_owned()
            } else {
                item.summary.clone()
            };
            let source = item.formatted_source();
            let meta = match (source, item.formatted_time()) {
                (Some(src), Some(ts)) => Some(if t.zh {
                    format!("来源：{src} · {ts}")
                } else {
                    format!("From {src} · {ts}")
                }),
                (Some(src), None) => Some(if t.zh {
                    format!("来源：{src}")
                } else {
                    format!("From {src}")
                }),
                (None, Some(ts)) => Some(ts),
                (None, None) => None,
            };
            list = list.child(
                row()
                    .id(("inter-session-queue-item", i))
                    .items_start()
                    .px(px(8.))
                    .py(px(6.))
                    .gap(px(8.))
                    .rounded(px(8.))
                    .bg(t.c("bg-surface"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .flex_shrink_0()
                            .px(px(5.))
                            .py(px(1.))
                            .rounded(px(5.))
                            .bg(t.c("bg-subtle"))
                            .text_size(px(t.ui - 2.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-muted"))
                            .child(format!("#{}", item.order)),
                    )
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(t.ui - 1.))
                                    .text_color(t.c("shell-ink"))
                                    .when(count > 5, |d| d.truncate())
                                    .child(summary),
                            )
                            .when_some(meta, |d, line| {
                                d.child(
                                    div()
                                        .truncate()
                                        .text_size(px(t.ui - 2.))
                                        .text_color(t.c("shell-faint"))
                                        .child(line),
                                )
                            }),
                    ),
            );
        }

        let max_list_h = if count > 5 { 210. } else { 240. };
        Some(
            div()
                .w_full()
                .px(px(6.))
                .pt(px(4.))
                .child(
                    col()
                        .id(("inter-session-queue-expanded", index))
                        .w_full()
                        .rounded(px(10.))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .bg(t.c("bg-subtle"))
                        .child(
                            row()
                                .px(px(10.))
                                .py(px(7.))
                                .gap(px(8.))
                                .border_b(px(1.))
                                .border_color(t.c("border-subtle"))
                                .child(icon("Clock01Icon", 14., t.c("shell-muted")))
                                .child(
                                    row()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .text_size(px(t.ui - 1.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("shell-ink"))
                                                .child(header_count),
                                        )
                                        .when(width >= 420., |d| {
                                            d.child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_size(px(t.ui - 1.5))
                                                    .text_color(t.c("shell-faint"))
                                                    .child(format!("· {note}")),
                                            )
                                        }),
                                )
                                .child(
                                    row()
                                        .id(("inter-session-queue-hide", index))
                                        .role(gpui::Role::Button)
                                        .px(px(6.))
                                        .py(px(2.))
                                        .gap(px(3.))
                                        .rounded(px(6.))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(t.c("shell-hover")))
                                        .text_size(px(t.ui - 1.5))
                                        .text_color(t.c("shell-muted"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(sess) = this.sessions.get_mut(index) {
                                                sess.inter_session_queue.toggle();
                                                cx.notify();
                                            }
                                        }))
                                        .child(t.tr("Hide", "收起"))
                                        .child(icon("ArrowDown01Icon", 12., t.c("shell-faint"))),
                                ),
                        )
                        .child(
                            div()
                                .relative()
                                .min_w_0()
                                .max_h(px(max_list_h))
                                .child(
                                    div()
                                        .id(("inter-session-queue-scroll", index))
                                        .max_h(px(max_list_h))
                                        .overflow_y_scroll()
                                        .track_scroll(&queue.scroll)
                                        .child(list),
                                )
                                .child(ui::scrollbar(
                                    "inter-session-queue-scrollbar",
                                    &queue.scroll,
                                    t,
                                )),
                        ),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_and_formats_pending_inter_session_items() {
        let mut state = InterSessionQueueState::default();
        assert_eq!(state.collapsed_height(), 0.);

        let item: PendingInterSessionItem = serde_json::from_str(
            r#"{
                "id": "isq-1",
                "order": 1,
                "summary": "Review pull request #42",
                "enqueuedAt": 1730000000000,
                "sourceLabel": "Release Bot",
                "sourceHostName": "Mac Studio"
            }"#,
        )
        .unwrap();
        assert_eq!(
            item.formatted_source().as_deref(),
            Some("Mac Studio · Release Bot")
        );

        state.replace(vec![item]);
        assert_eq!(state.collapsed_height(), 40.);
        state.toggle();
        assert!(state.expanded);

        // Clearing collapses the strip automatically.
        state.replace(Vec::new());
        assert!(!state.expanded);
        assert_eq!(state.collapsed_height(), 0.);
    }
}
