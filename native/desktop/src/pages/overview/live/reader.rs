use super::*;
use crate::inbox_live::{InboxAnswerReply, InboxDecision, InboxDecisionAnswer, InboxStatus};
use crate::reminders_live::{OffsetAt, parse_wall_time};
use time::{Duration, OffsetDateTime};

#[derive(Default)]
pub(super) struct DecisionDraft {
    choice: Option<String>,
    pub(super) input: Option<Entity<InputState>>,
    writing: bool,
}

fn sub_answer(
    sub: &InboxDecision,
    choice: Option<&str>,
    text: Option<&str>,
) -> Option<InboxDecisionAnswer> {
    if sub.answered.is_some() {
        return None;
    }
    let choice = choice.filter(|id| sub.choices.iter().any(|c| c.id == *id));
    let text = text.map(str::trim).filter(|text| !text.is_empty());
    if choice.is_none() && text.is_none() {
        return None;
    }
    Some(InboxDecisionAnswer {
        item_id: sub.id.clone(),
        choice_id: choice.map(str::to_owned),
        text: if choice.is_none() {
            text.map(str::to_owned)
        } else {
            None
        },
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Preset {
    Hour,
    Tonight,
    Morning,
    Monday,
}

impl Preset {
    fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Hour => t.tr("In 1 hour", "1 小时后"),
            Self::Tonight => t.tr("Tonight, 20:00", "今晚 20:00"),
            Self::Morning => t.tr("Tomorrow, 09:00", "明早 09:00"),
            Self::Monday => t.tr("Next Monday, 09:00", "下周一 09:00"),
        }
    }

    fn at(self, now: i64, offset: OffsetAt) -> Option<i64> {
        if self == Self::Hour {
            return now.checked_add(3_600_000);
        }
        let utc = OffsetDateTime::from_unix_timestamp(now.div_euclid(1000)).ok()?;
        let today = utc.to_offset(offset(utc)).date();
        let (days, hour) = match self {
            Self::Tonight => (0, 20),
            Self::Morning => (1, 9),
            Self::Monday => (7 - i64::from(today.weekday().number_days_from_monday()), 9),
            Self::Hour => unreachable!(),
        };
        let date = today.checked_add(Duration::days(days))?;
        parse_wall_time(&format!("{date}T{hour:02}:00"), offset).filter(|&at| at > now)
    }
}

fn decision_input(
    t: Theme,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Entity<InputState> {
    let input =
        cx.new(|cx| InputState::new(window, cx).placeholder(t.tr("Your answer…", "输入你的回答…")));
    cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
        if matches!(event, InputEvent::Change) {
            cx.notify();
        }
    })
    .detach();
    input
}

impl Workbench {
    pub(super) fn ensure_decision_inputs(
        &mut self,
        item: &InboxItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        let drafts = &mut self.pages.overview.live.dashboard.drafts;
        for sub in &item.details.items {
            let key = (item.id.clone(), sub.id.clone());
            if sub.answered.is_some() {
                drafts.remove(&key);
            } else if sub.choices.is_empty() {
                drafts.entry(key).or_insert_with(|| DecisionDraft {
                    writing: true,
                    choice: None,
                    input: Some(decision_input(t, window, cx)),
                });
            }
        }
    }

    fn decision_answers(&self, item: &InboxItem, cx: &Context<Self>) -> Vec<InboxDecisionAnswer> {
        let drafts = &self.pages.overview.live.dashboard.drafts;
        item.details
            .items
            .iter()
            .filter_map(|sub| {
                let d = drafts.get(&(item.id.clone(), sub.id.clone()))?;
                if d.writing {
                    let value = d.input.as_ref()?.read(cx).value();
                    sub_answer(sub, None, Some(value.as_ref()))
                } else {
                    sub_answer(sub, d.choice.as_deref(), None)
                }
            })
            .collect()
    }

    pub(super) fn decision_button(
        &self,
        item: &InboxItem,
        has_note: bool,
        cx: &Context<Self>,
    ) -> (String, bool) {
        let t = self.theme;
        let picked = self.decision_answers(item, cx).len();
        let left = item
            .details
            .items
            .iter()
            .filter(|sub| sub.answered.is_none())
            .count();
        let label = if picked > 0 && picked < left {
            if t.zh {
                format!("先发送 {picked} 项")
            } else {
                format!("Send {picked} first")
            }
        } else {
            t.tr("Send reply", "发送回复").to_owned()
        };
        (label, picked > 0 || has_note)
    }

    pub(super) fn submit_inbox_decisions(&mut self, item: &InboxItem, cx: &mut Context<Self>) {
        if item.status != InboxStatus::Open || self.live_inbox.bulk_busy() {
            return;
        }
        let items = self.decision_answers(item, cx);
        let text = self
            .pages
            .overview
            .live
            .reply_input(&item.id)
            .map(|input| input.read(cx).value().trim().to_owned())
            .filter(|s| !s.is_empty());
        if items.is_empty() && text.is_none() {
            self.notice(
                self.theme.tr(
                    "Answer a question or write a reply.",
                    "请回答至少一项或输入回复。",
                ),
                cx,
            );
            return;
        }
        self.answer_live_inbox(
            item.id.clone(),
            InboxAnswer::Reply(InboxAnswerReply {
                items,
                option: None,
                text,
            }),
            cx,
        );
    }

    pub(super) fn decision_list(&self, item: &InboxItem, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let ui = &self.pages.overview.live.dashboard;
        let mut list = col().gap(px(10.));
        for (index, sub) in item.details.items.iter().enumerate() {
            let key = (item.id.clone(), sub.id.clone());
            let mut heading = row()
                .gap(px(8.))
                .items_start()
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("text-tertiary"))
                        .child((index + 1).to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .whitespace_normal()
                        .text_size(px(13. * t.ui_scale()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-primary"))
                        .child(sub.title.clone()),
                );
            if let Some(tag) = &sub.tag {
                heading = heading.child(pill_badge(
                    tag.clone(),
                    t.c("bg-hover"),
                    t.c("text-secondary"),
                ));
            }
            let mut card = surface_card(t).p(px(12.)).gap(px(8.)).child(heading);
            if let Some(context) = &sub.context {
                card = card.child(
                    div()
                        .text_color(t.c("text-secondary"))
                        .text_size(px(12.5))
                        .whitespace_normal()
                        .child(context.clone()),
                );
            }
            if let Some(answer) = &sub.answered {
                card = card.child(
                    row()
                        .gap(px(6.))
                        .child(icon("Tick02Icon", 14., t.c("success")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal()
                                .text_size(px(12.5))
                                .text_color(t.c("text-primary"))
                                .child(answer.label.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(t.c("text-tertiary"))
                                .child(t.tr("Answered", "已回答")),
                        ),
                );
            } else if item.status == InboxStatus::Open {
                let draft = ui.drafts.get(&key);
                let writing = draft.is_some_and(|d| d.writing);
                let mut choices = row().flex_wrap().gap(px(7.));
                for (i, c) in sub.choices.iter().enumerate() {
                    let choice_id = c.id.clone();
                    let selected =
                        !writing && draft.and_then(|d| d.choice.as_ref()) == Some(&choice_id);
                    let key = key.clone();
                    let title = if c.recommended {
                        format!("{} · {}", c.title, t.tr("Recommended", "推荐"))
                    } else {
                        c.title.clone()
                    };
                    choices = choices.child(
                        chip_btn(("ov-decision", index * 8 + i), title, selected, t).on_click(
                            cx.listener(move |this, _, _, cx| {
                                if this.live_inbox.bulk_busy() {
                                    return;
                                }
                                let d = this
                                    .pages
                                    .overview
                                    .live
                                    .dashboard
                                    .drafts
                                    .entry(key.clone())
                                    .or_default();
                                d.writing = false;
                                d.choice = (!selected).then(|| choice_id.clone());
                                cx.notify();
                            }),
                        ),
                    );
                }
                if !sub.choices.is_empty() {
                    choices = choices.child(
                        chip_btn(
                            ("ov-custom-answer", index),
                            t.tr("My own answer…", "自己填写…"),
                            writing,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                if this.live_inbox.bulk_busy() {
                                    return;
                                }
                                let d = this
                                    .pages
                                    .overview
                                    .live
                                    .dashboard
                                    .drafts
                                    .entry(key.clone())
                                    .or_default();
                                d.writing = !d.writing;
                                d.choice = None;
                                if d.writing {
                                    let input = d
                                        .input
                                        .get_or_insert_with(|| decision_input(t, window, cx));
                                    input.read(cx).focus_handle(cx).focus(window, cx);
                                }
                                cx.notify();
                            },
                        )),
                    );
                    card = card.child(choices);
                }
                if writing && let Some(input) = draft.and_then(|d| d.input.as_ref()) {
                    card = card.child(Input::new(input).w_full().text_size(px(12.5)));
                }
            }
            list = list.child(card);
        }
        list
    }

    pub(super) fn message_details(
        &self,
        item: &InboxItem,
        now: i64,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mut info = col()
            .gap(px(8.))
            .text_size(px(12.))
            .text_color(t.c("text-secondary"));
        if item.is_deferred(now)
            && let Some(at) = item.later_at
        {
            let id = item.id.clone();
            let when = format_reminder_time(at, now, local_offset_at, t.zh);
            info =
                info.child(
                    row()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(icon("Clock01Icon", 14., t.c("icon-default")))
                        .child(format!("{} {when}", t.tr("Snoozed until", "已推迟至")))
                        .child(
                            action_btn(
                                "ov-unsnooze",
                                None,
                                t.tr("Bring back", "取消稍后"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| this.reopen_live_inbox(id.clone(), cx),
                            )),
                        ),
                );
        }
        if let Some(n) = item.details.times.filter(|&n| n > 1) {
            info = info.child(div().text_color(t.c("danger")).child(if t.zh {
                format!("已连续失败 {n} 次")
            } else {
                format!("Failed {n} times")
            }));
        }
        if let Some(run) = &item.details.finished {
            let sec = run.duration_ms.max(0) / 1_000;
            let duration = if sec < 60 {
                format!("{sec}s")
            } else {
                format!("{}m {:02}s", sec / 60, sec % 60)
            };
            info = info.child(if t.zh {
                format!("{} 步 · 用时 {duration}", run.steps)
            } else {
                format!("{} steps · {duration}", run.steps)
            });
            for (i, pr) in run.pull_requests.iter().enumerate() {
                let url = pr.url.clone();
                let mut title = format!("{} #{}", pr.repo, pr.number);
                if let Some(state) = &pr.state {
                    title.push_str(&format!(" · {state}"));
                }
                info = info.child(
                    row().child(
                        action_btn(
                            ("ov-report-pr", i),
                            Some("ArrowUpRight01Icon"),
                            title,
                            false,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| this.request_link(&url, window, cx),
                        )),
                    ),
                );
            }
        }
        if item.details.auto_archive_summary {
            let archived = self
                .sessions
                .iter()
                .find(|s| s.live.session_key() == Some(item.session_id.as_str()))
                .map(|s| s.archived)
                .or(item.details.session_archived);
            let label = match archived {
                Some(true) => t.tr("Session archived", "会话已归档"),
                Some(false) if item.details.was_archived => t.tr("Session restored", "会话已恢复"),
                _ => t.tr("Session summary", "会话摘要"),
            };
            info = info.child(
                row()
                    .gap(px(6.))
                    .child(icon("Archive01Icon", 13., t.c("icon-default")))
                    .child(label),
            );
        }
        if let Some(note) = &item.details.not_done {
            info = info.child(
                surface_card(t)
                    .p(px(12.))
                    .gap(px(5.))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("warning"))
                            .child(t.tr("Not done", "尚未完成")),
                    )
                    .child(div().whitespace_normal().child(note.clone())),
            );
        }
        info
    }

    pub(super) fn inbox_restore_on_send(&self, item: &InboxItem) -> bool {
        self.sessions
            .iter()
            .find(|s| s.live.session_key() == Some(item.session_id.as_str()))
            .map(|s| s.archived)
            .or(item.details.session_archived)
            .unwrap_or(false)
    }

    pub(super) fn resolved_reader_footer(&self, item: &InboxItem, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let mut body = col().gap(px(8.));
        if let Some(done) = &item.done {
            body = body.child(
                row()
                    .flex_wrap()
                    .gap(px(8.))
                    .text_size(px(12.5))
                    .child(icon("Tick02Icon", 14., t.c("success")))
                    .child(
                        div()
                            .whitespace_normal()
                            .text_color(t.c("text-primary"))
                            .child(item.done_summary_label(t)),
                    )
                    .child(
                        div()
                            .text_color(t.c("text-tertiary"))
                            .child(format_inbox_timestamp(done.at, t.zh)),
                    ),
            );
            if let Some(message) = done
                .outcome
                .as_deref()
                .filter(|s| !s.is_empty() && Some(*s) != done.label.as_deref())
            {
                body = body.child(
                    div()
                        .text_size(px(12.5))
                        .whitespace_normal()
                        .text_color(t.c("text-secondary"))
                        .child(message.to_owned()),
                );
            }
        }
        if let Some(input) = self.pages.overview.live.reply_input(&item.id) {
            let id = item.id.clone();
            let label = if self.inbox_restore_on_send(item) {
                t.tr("Restore and send", "恢复会话并发送")
            } else {
                t.tr("Send reply", "发送回复")
            };
            if self.live_inbox.busy_item(&item.id) {
                body = body.child(
                    div()
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Submitting…", "正在提交…")),
                );
            } else {
                body = body.child(
                    row()
                        .gap(px(8.))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .child(Input::new(input).w_full().text_size(px(12.5))),
                        )
                        .child(
                            action_btn("ov-note", Some("ArrowUpRight01Icon"), label, true, t)
                                .when(!self.services_ready() || self.live_inbox.bulk_busy(), |r| {
                                    r.opacity(0.5)
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if this
                                        .live_inbox
                                        .item(&id)
                                        .is_some_and(|item| item.status == InboxStatus::Done)
                                    {
                                        this.submit_live_inbox_primary(&id, window, cx);
                                    }
                                })),
                        ),
                );
            }
        }
        let id = item.id.clone();
        body.child(
            row().child(
                action_btn(
                    "ov-reader-reopen",
                    Some("RefreshIcon"),
                    t.tr("Reopen", "重新打开"),
                    false,
                    t,
                )
                .when(!self.services_ready() || self.live_inbox.bulk_busy(), |r| {
                    r.opacity(0.5)
                })
                .on_click(
                    cx.listener(move |this, _, _, cx| this.reopen_live_inbox(id.clone(), cx)),
                ),
            ),
        )
    }

    pub(super) fn toggle_inbox_later(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.services_ready() || self.live_inbox.bulk_busy() {
            return;
        }
        let ui = &mut self.pages.overview.live.dashboard;
        ui.snooze = (ui.snooze.as_deref() != Some(id)).then(|| id.to_owned());
        ui.custom_time = ui
            .snooze
            .as_ref()
            .map(|_| cx.new(|cx| InputState::new(window, cx).placeholder("YYYY-MM-DD HH:mm")));
        cx.notify();
    }

    pub(super) fn later_choices(&self, item: &InboxItem, now: i64, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let mut presets = row().flex_wrap().gap(px(6.));
        for (i, preset) in [
            Preset::Hour,
            Preset::Tonight,
            Preset::Morning,
            Preset::Monday,
        ]
        .into_iter()
        .enumerate()
        {
            if preset.at(now, local_offset_at).is_none() {
                continue;
            }
            let id = item.id.clone();
            presets = presets.child(
                chip_btn(("ov-later-preset", i), preset.label(t), false, t).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if let Some(at) = preset.at(now_millis(), local_offset_at) {
                            this.pages.overview.live.dashboard.snooze = None;
                            this.pages.overview.live.dashboard.custom_time = None;
                            this.snooze_live_inbox(id.clone(), Some(at), cx);
                        }
                    },
                )),
            );
        }
        let mut body = surface_card(t).gap(px(8.)).p(px(10.)).child(presets);
        if let Some(input) = self.pages.overview.live.dashboard.custom_time.as_ref() {
            let id = item.id.clone();
            body = body.child(
                row()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(input).w_full().text_size(px(12.))),
                    )
                    .child(
                        action_btn(
                            "ov-later-custom",
                            None,
                            t.tr("Set time", "设定时间"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let Some(input) = &this.pages.overview.live.dashboard.custom_time
                            else {
                                return;
                            };
                            let wall = input.read(cx).value().trim().replace(' ', "T");
                            if let Some(at) = parse_wall_time(&wall, local_offset_at)
                                .filter(|&at| at > now_millis())
                            {
                                this.pages.overview.live.dashboard.snooze = None;
                                this.snooze_live_inbox(id.clone(), Some(at), cx);
                            } else {
                                this.notice(
                                    t.tr(
                                        "Enter a future local date and time.",
                                        "请输入未来的本地日期和时间。",
                                    ),
                                    cx,
                                );
                            }
                        })),
                    ),
            );
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use time::UtcOffset;

    #[test]
    fn choices_require_explicit_input_and_answered_items_stay_locked() {
        let mut sub: InboxDecision = serde_json::from_value(json!({
            "id":"os","title":"System","choices":[{"id":"win","title":"Windows","recommended":true}]
        }))
        .unwrap();
        assert_eq!(sub_answer(&sub, None, None), None);
        assert_eq!(sub_answer(&sub, Some("missing"), None), None);
        assert_eq!(sub_answer(&sub, None, Some("  ")), None);
        let custom = sub_answer(&sub, None, Some("  Other  ")).unwrap();
        assert_eq!(custom.text.as_deref(), Some("Other"));
        assert_eq!(
            serde_json::to_value(sub_answer(&sub, Some("win"), None).unwrap()).unwrap(),
            json!({"itemId":"os","choiceId":"win"})
        );
        sub.answered = Some(serde_json::from_value(json!({"label":"Windows","at":10})).unwrap());
        assert_eq!(sub_answer(&sub, Some("win"), None), None);
    }

    #[test]
    fn next_monday_never_means_today_and_tonight_expires_at_twenty() {
        fn utc(_: OffsetDateTime) -> UtcOffset {
            UtcOffset::UTC
        }
        let at = |wall: &str| parse_wall_time(wall, utc).unwrap();
        let monday = at("2026-06-15T19:59");
        assert_eq!(Preset::Monday.at(monday, utc), Some(at("2026-06-22T09:00")));
        assert_eq!(
            Preset::Tonight.at(monday, utc),
            Some(at("2026-06-15T20:00"))
        );
        assert_eq!(Preset::Tonight.at(monday + 60_000, utc), None);
        assert_eq!(
            Preset::Morning.at(monday, utc),
            Some(at("2026-06-16T09:00"))
        );
    }
}
