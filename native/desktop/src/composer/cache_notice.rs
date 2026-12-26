//! Pre-send cache expiration and post-turn hit drop notices share one surface.
//! Each can be dismissed independently for a single request in a single session.
use gpui::{
    Context, Div, FontWeight, HighlightStyle, MouseButton, Role, Stateful, StyledText, Task, div,
    prelude::*, px,
};
use gpui_component::tooltip::Tooltip;
use std::time::Duration;

use crate::{
    Workbench,
    host::live::Status,
    session::{CacheDropReason, PromptCacheDrop, PromptCacheExpiry},
    settings::TokenUnit,
    sidebar::plan_ring::now_ms,
    ui::{Theme, col, icon, row, test_target, ui_medium},
};

const MAX_DISMISSED_SESSIONS: usize = 64;
const NARROW_NOTICE_WIDTH: f32 = 420.;

#[derive(Default)]
pub(super) struct State {
    dismissed: Vec<(String, i64)>,
    expired: Vec<(String, i64)>,
    next: Option<(i64, Task<()>)>,
}

fn record(history: &mut Vec<(String, i64)>, session_key: &str, at: i64) {
    if session_key.is_empty() || at <= 0 {
        return;
    }
    history.retain(|(key, _)| key != session_key);
    history.push((session_key.to_owned(), at));
    if history.len() > MAX_DISMISSED_SESSIONS {
        history.remove(0);
    }
}

impl State {
    fn dismissed_at(&self, session_key: &str) -> Option<i64> {
        self.dismissed
            .iter()
            .rev()
            .find(|(key, _)| key == session_key)
            .map(|(_, at)| *at)
    }

    fn dismiss(&mut self, session_key: &str, at: i64) {
        record(&mut self.dismissed, session_key, at);
    }

    /// A split view can contain several occupied composers. Wake for the first
    /// deadline; the next render schedules the remaining one, without polling.
    pub(super) fn schedule_expiry(&mut self, deadline: i64, cx: &mut Context<Workbench>) {
        let now = now_ms();
        if deadline <= now || self.next.as_ref().is_some_and(|(at, _)| *at <= deadline) {
            return;
        }
        let delay = Duration::from_millis((deadline - now) as u64);
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |this, cx| {
                this.composer.cache_notice.next = None;
                cx.notify();
            });
        });
        self.next = Some((deadline, timer));
    }

    fn show_expiry(&self, key: &str, cache: PromptCacheExpiry, now: i64) -> bool {
        cache.used > 0
            && cache.last_request_at > 0
            && cache.expires_at > cache.last_request_at
            && now >= cache.expires_at
            && !self
                .expired
                .iter()
                .any(|(id, at)| id == key && *at == cache.last_request_at)
    }
}

pub(super) struct Visibility<'a> {
    pub(super) live_mode: bool,
    pub(super) enabled: bool,
    pub(super) drop: Option<&'a PromptCacheDrop>,
    pub(super) session_key: Option<&'a str>,
    pub(super) running: bool,
    pub(super) waiting: bool,
    pub(super) status: Option<Status>,
    pub(super) archived: bool,
    pub(super) is_draft: bool,
    pub(super) dismissed_at: Option<i64>,
}

impl<'a> Visibility<'a> {
    fn idle_session(&self) -> Option<&'a str> {
        if !self.live_mode
            || self.archived
            || self.is_draft
            || self.running
            || self.waiting
            || matches!(
                self.status,
                Some(Status::Starting | Status::Running | Status::AwaitingPermission)
            )
        {
            return None;
        }
        self.session_key.filter(|k| !k.is_empty())
    }
}

pub(super) fn should_show(input: Visibility<'_>) -> Option<&PromptCacheDrop> {
    input.idle_session()?;
    let drop = input.drop.filter(|drop| drop.is_valid())?;
    (input.enabled && input.dismissed_at != Some(drop.at)).then_some(drop)
}

fn expiry_lines(
    cache: PromptCacheExpiry,
    t: Theme,
    unit: TokenUnit,
) -> (&'static str, String, String) {
    let tokens = super::usage::token_count(cache.used, t.zh, unit);
    let estimate = cache.estimate;
    let title = if estimate {
        t.tr("Prompt cache probably expired", "提示词缓存可能已过期")
    } else {
        t.tr("Prompt cache expired", "提示词缓存已过期")
    };
    let cost = if t.zh {
        let condition = if estimate { "如果已过期，" } else { "" };
        format!("{condition}下一条消息会按全价重新读取约 {tokens} token")
    } else {
        let subject = if estimate {
            "If it has expired, the"
        } else {
            "The"
        };
        format!("{subject} next message reads about {tokens} tokens again at full price")
    };
    (title, cost, tokens)
}

fn expiry_message(t: Theme, width: f32, title: &str, cost: &str, tokens: &str) -> StyledText {
    let (short, full) = if t.zh { (450., 680.) } else { (590., 960.) };
    let line = if width < short {
        format!("{title} · ~{tokens}")
    } else if width < full {
        if t.zh {
            format!("{title} · 下一条全价重读约 {tokens}")
        } else {
            format!("{title} · Next message rereads ~{tokens}")
        }
    } else {
        format!("{title} · {cost}")
    };
    let emphasis = |weight| HighlightStyle {
        color: Some(t.c("composer-ink")),
        font_weight: Some(weight),
        ..Default::default()
    };
    let token_start = line
        .find(tokens)
        .expect("expiry notice includes the token count");
    StyledText::new(line).with_highlights([
        (0..title.len(), emphasis(ui_medium(t))),
        (
            token_start..token_start + tokens.len(),
            emphasis(FontWeight::SEMIBOLD),
        ),
    ])
}

fn reason_label(reason: CacheDropReason, t: Theme) -> &'static str {
    match reason {
        CacheDropReason::ModelChanged => t.tr("Model changed", "切换了模型"),
        CacheDropReason::Compacted => t.tr("Context compacted", "已压缩上下文"),
        CacheDropReason::Expired => t.tr("Cache expired mid-turn", "回合中缓存过期"),
    }
}

fn format_usd(amount: f64, zh: bool) -> String {
    if zh {
        format!("US${amount:.2}")
    } else {
        format!("${amount:.2}")
    }
}

pub(super) fn summary_lines(
    drop: &PromptCacheDrop,
    t: Theme,
    unit: TokenUnit,
) -> (&'static str, String, Option<String>) {
    let title = t.tr("Prompt cache hit dropped", "提示词缓存命中下降");
    let before = (drop.baseline_share * 100.0).round() as u8;
    let after = (drop.current_share * 100.0).round() as u8;
    let cached = super::usage::token_count(drop.current_cache_read, t.zh, unit);
    let total = super::usage::token_count(drop.current_total_input, t.zh, unit);
    let change = if t.zh {
        format!("{before}% → {after}%（{total} 输入中仅缓存命中 {cached}）。")
    } else {
        format!("{before}% → {after}% ({cached} of {total} input tokens cached).")
    };
    let mut details = Vec::with_capacity(2);
    if let Some(reason) = drop.reason {
        details.push(reason_label(reason, t).to_owned());
    }
    if let Some(cost) = drop.valid_extra_cost_usd() {
        let usd = format_usd(cost, t.zh);
        details.push(if t.zh {
            format!("按 API 价约多花 {usd}")
        } else {
            format!("~{usd} extra at API prices")
        });
    }
    let detail = (!details.is_empty()).then(|| details.join(" · "));
    (title, change, detail)
}

impl Workbench {
    pub(super) fn cache_notice_tray(
        &self,
        index: usize,
        width: f32,
        has_content: bool,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let session = self.sessions.get(index)?;
        if session
            .host_info
            .swarm
            .as_ref()
            .is_some_and(|s| s.worker.is_some())
        {
            return None;
        }
        let key = session.live.session_key();
        let notices = &self.composer.cache_notice;
        let visibility = Visibility {
            live_mode: self.live.is_some() && !self.demo,
            enabled: self.settings.prompt_cache_drop_notice,
            drop: session.host_info.cache_drop.as_ref(),
            session_key: key,
            running: session.running,
            waiting: session.waiting,
            status: session.host_info.status,
            archived: session.archived,
            is_draft: session.is_draft(),
            dismissed_at: key.and_then(|k| notices.dismissed_at(k)),
        };
        let key = visibility.idle_session()?;
        let expiry = session.host_info.cache_expiry.filter(|cache| {
            self.settings.prompt_cache_notices
                && has_content
                && notices.show_expiry(key, *cache, now_ms())
        });
        let t = self.theme;
        let (at, card) = if let Some(cache) = expiry {
            (
                cache.last_request_at,
                self.cache_expiry_row(index, width, cache, cx),
            )
        } else {
            let drop = should_show(visibility)?;
            (drop.at, self.cache_drop_card(index, width, drop))
        };
        let expired = expiry.is_some();
        let key = key.to_owned();
        let dismiss_label = t.tr("Dismiss", "关闭");

        let dismiss_id = if expired {
            "cache-expiry-dismiss"
        } else {
            "cache-drop-dismiss"
        };
        let dismiss = test_target(row(), dismiss_id)
            .id((dismiss_id, index))
            .size(px(24.))
            .justify_center()
            .flex_shrink_0()
            .rounded(px(6.))
            .role(Role::Button)
            .aria_label(dismiss_label)
            .tab_stop(true)
            .focusable()
            .cursor_pointer()
            .hover(|s| s.bg(t.c("composer-chip-hover")))
            .focus_visible(|s| {
                s.bg(t.c("control-on-tint"))
                    .border_1()
                    .border_color(t.c("focus-ring-color"))
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                let notices = &mut this.composer.cache_notice;
                if expired {
                    record(&mut notices.expired, &key, at);
                } else {
                    notices.dismiss(&key, at);
                }
                cx.notify();
                cx.stop_propagation();
            }))
            .child(icon("Cancel01Icon", 12., t.c("composer-muted")));

        Some(
            div()
                .w_full()
                .min_w_0()
                .px(px(4.))
                .pt(px(4.))
                .when(expired, |tray| {
                    test_target(tray, "cache-expiry-notice").pb(px(4.))
                })
                .child(card.child(dismiss)),
        )
    }

    fn cache_expiry_row(
        &self,
        index: usize,
        width: f32,
        cache: PromptCacheExpiry,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let (title, cost, tokens) = expiry_lines(cache, t, self.settings.usage_token_unit);
        let message = expiry_message(t, width / t.ui_scale(), title, &cost, &tokens);
        let tip = format!("{title} · {cost}");
        let label = t.tr("Don’t show again", "不再提示");
        row()
            .id(("cache-expiry-notice", index))
            .w_full()
            .min_w_0()
            .gap(px(8.))
            .pl(px(10.))
            .pr(px(4.))
            .py(px(3.))
            .rounded(px(12.))
            .bg(t.c("tone-amber-fill"))
            .text_size(px(t.ui))
            .line_height(px(t.ui + 5.))
            .text_color(t.c("composer-muted"))
            .role(Role::Status)
            .aria_label(title)
            .aria_description(cost)
            .child(icon("Timer02Icon", 14., t.c("tone-amber")))
            .child(
                test_target(div(), "cache-expiry-text")
                    .id(("cache-expiry-text", index))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .child(message),
            )
            .child(
                test_target(row(), "cache-expiry-disable")
                    .id(("cache-expiry-disable", index))
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .h(px(24.))
                    .px(px(6.))
                    .rounded(px(6.))
                    .role(Role::Button)
                    .aria_label(label)
                    .focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("composer-chip-hover")))
                    .focus_visible(|s| s.bg(t.c("control-on-tint")))
                    .text_color(t.c("text-secondary"))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.settings.prompt_cache_notices = false;
                        this.sync_live_settings(cx);
                        cx.notify();
                        cx.stop_propagation();
                    }))
                    .child(label),
            )
    }

    fn cache_drop_card(&self, index: usize, width: f32, drop: &PromptCacheDrop) -> Stateful<Div> {
        let t = self.theme;
        let narrow = width < NARROW_NOTICE_WIDTH;
        let (title, change, detail) = summary_lines(drop, t, self.settings.usage_token_unit);
        let glyph = if drop.reason == Some(CacheDropReason::Expired) {
            "Timer02Icon"
        } else {
            "Database02Icon"
        };
        row()
            .id(("cache-drop-notice", index))
            .w_full()
            .min_w_0()
            .items_start()
            .gap(px(8.))
            .px(px(if narrow { 8. } else { 10. }))
            .py(px(if narrow { 7. } else { 8. }))
            .rounded(px(12.))
            .bg(t.c("composer-bg"))
            .border_1()
            .border_color(t.c("tone-amber-edge"))
            .role(Role::Status)
            .aria_label(title)
            .child(
                div()
                    .mt(px(2.))
                    .flex_shrink_0()
                    .child(icon(glyph, 14., t.c("tone-amber"))),
            )
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .min_w_0()
                            .text_size(px(12.5))
                            .line_height(px(17.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("composer-ink"))
                            .whitespace_normal()
                            .child(title),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .text_size(px(12.))
                            .line_height(px(16.5))
                            .text_color(t.c("composer-muted"))
                            .whitespace_normal()
                            .child(change),
                    )
                    .when_some(detail, |d, line| {
                        d.child(
                            div()
                                .min_w_0()
                                .text_size(px(11.5))
                                .line_height(px(16.))
                                .text_color(t.c("composer-muted"))
                                .whitespace_normal()
                                .child(line),
                        )
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_drop(at: i64) -> PromptCacheDrop {
        PromptCacheDrop {
            at,
            baseline_share: 0.92,
            current_share: 0.25,
            baseline_cache_read: 46_000,
            current_cache_read: 12_500,
            current_total_input: 50_000,
            missed_tokens: 37_500,
            reason: Some(CacheDropReason::Expired),
            extra_cost_usd: Some(0.14),
        }
    }

    fn ready_visibility(
        drop: Option<&PromptCacheDrop>,
        dismissed_at: Option<i64>,
    ) -> Visibility<'_> {
        Visibility {
            live_mode: true,
            enabled: true,
            drop,
            session_key: Some("sess-1"),
            running: false,
            waiting: false,
            status: Some(Status::Ready),
            archived: false,
            is_draft: false,
            dismissed_at,
        }
    }

    #[test]
    fn expired_cache_requires_an_elapsed_deadline_and_a_fresh_request_per_session() {
        let mut state = State::default();
        let expiry = PromptCacheExpiry {
            used: 20_000,
            estimate: false,
            last_request_at: 1_000,
            expires_at: 301_000,
        };
        assert!(!state.show_expiry("first", expiry, 300_999));
        assert!(state.show_expiry("first", expiry, 301_000));
        record(&mut state.expired, "first", expiry.last_request_at);
        assert!(!state.show_expiry("first", expiry, 302_000));
        assert!(state.show_expiry("second", expiry, 302_000));
        assert_eq!(state.dismissed_at("first"), None);
        let later = PromptCacheExpiry {
            last_request_at: 2_000,
            expires_at: 302_000,
            ..expiry
        };
        assert!(state.show_expiry("first", later, 302_000));
        assert!(!state.show_expiry(
            "first",
            PromptCacheExpiry {
                expires_at: 0,
                ..expiry
            },
            302_000
        ));
    }

    #[test]
    fn expiration_copy_distinguishes_estimates_from_agent_reported_lifetimes() {
        let expiry = PromptCacheExpiry {
            used: 25_000,
            estimate: false,
            last_request_at: 1_000,
            expires_at: 301_000,
        };
        let en = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let zh = Theme { zh: true, ..en };
        assert_eq!(
            expiry_lines(expiry, en, TokenUnit::Kmb),
            (
                "Prompt cache expired",
                "The next message reads about 25K tokens again at full price".into(),
                "25K".into()
            )
        );
        assert_eq!(
            expiry_lines(
                PromptCacheExpiry {
                    estimate: true,
                    ..expiry
                },
                zh,
                TokenUnit::Kmb
            ),
            (
                "提示词缓存可能已过期",
                "如果已过期，下一条消息会按全价重新读取约 25K token".into(),
                "25K".into()
            )
        );
    }

    #[test]
    fn visibility_honors_setting_running_waiting_isolation_and_per_session_at_anchor() {
        let drop1 = sample_drop(1000);
        let drop2 = sample_drop(2000);
        let mut state = State::default();

        // Visible when live, enabled, settled and not yet dismissed.
        assert_eq!(
            should_show(ready_visibility(Some(&drop1), None)),
            Some(&drop1)
        );

        // Disabled preference, demo/non-live mode, running, starting, waiting, draft or archived suppress.
        assert_eq!(
            should_show(Visibility {
                enabled: false,
                ..ready_visibility(Some(&drop1), None)
            }),
            None
        );
        assert_eq!(
            should_show(Visibility {
                live_mode: false,
                ..ready_visibility(Some(&drop1), None)
            }),
            None
        );
        assert_eq!(
            should_show(Visibility {
                running: true,
                ..ready_visibility(Some(&drop1), None)
            }),
            None
        );
        assert_eq!(
            should_show(Visibility {
                waiting: true,
                ..ready_visibility(Some(&drop1), None)
            }),
            None
        );
        assert_eq!(
            should_show(Visibility {
                status: Some(Status::Starting),
                ..ready_visibility(Some(&drop1), None)
            }),
            None
        );
        assert_eq!(
            should_show(Visibility {
                is_draft: true,
                ..ready_visibility(Some(&drop1), None)
            }),
            None
        );
        assert_eq!(
            should_show(Visibility {
                archived: true,
                ..ready_visibility(Some(&drop1), None)
            }),
            None
        );

        // Dismissing sess-1 at 1000 hides drop1 on sess-1 only, while sess-2 and a newer at=2000 still show.
        state.dismiss("sess-1", drop1.at);
        assert_eq!(
            should_show(ready_visibility(Some(&drop1), state.dismissed_at("sess-1"))),
            None
        );
        assert_eq!(
            should_show(Visibility {
                session_key: Some("sess-2"),
                ..ready_visibility(Some(&drop1), state.dismissed_at("sess-2"))
            }),
            Some(&drop1)
        );
        assert_eq!(
            should_show(ready_visibility(Some(&drop2), state.dismissed_at("sess-1"))),
            Some(&drop2)
        );
    }

    #[test]
    fn invalid_measured_values_are_rejected_and_missing_fields_are_never_guessed() {
        let mut bad = sample_drop(1000);
        bad.current_share = 1.5;
        assert!(!bad.is_valid());
        assert_eq!(should_show(ready_visibility(Some(&bad), None)), None);

        let mut zero_base = sample_drop(1000);
        zero_base.baseline_cache_read = 0;
        assert!(!zero_base.is_valid());

        let mut overflow = sample_drop(1000);
        overflow.current_cache_read = overflow.current_total_input + 1;
        assert!(!overflow.is_valid());

        // Missing reason and cost produce no detail line rather than guessing.
        let minimal = PromptCacheDrop {
            reason: None,
            extra_cost_usd: Some(0.004),
            ..sample_drop(1000)
        };
        assert_eq!(minimal.valid_extra_cost_usd(), None);
        let en = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let zh = Theme { zh: true, ..en };
        let (title_en, change_en, detail_en) = summary_lines(&minimal, en, TokenUnit::Kmb);
        assert_eq!(title_en, "Prompt cache hit dropped");
        assert_eq!(change_en, "92% → 25% (12.5K of 50K input tokens cached).");
        assert_eq!(detail_en, None);

        let full = sample_drop(1000);
        let (title_zh, change_zh, detail_zh) = summary_lines(&full, zh, TokenUnit::Kmb);
        assert_eq!(title_zh, "提示词缓存命中下降");
        assert_eq!(change_zh, "92% → 25%（50K 输入中仅缓存命中 12.5K）。");
        assert_eq!(
            detail_zh.as_deref(),
            Some("回合中缓存过期 · 按 API 价约多花 US$0.14")
        );
    }
}
