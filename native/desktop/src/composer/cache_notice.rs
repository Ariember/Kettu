//! Opt-in post-turn prompt cache hit-drop notice rendered above the composer.
//!
//! Displays only host-measured values projected onto `HostInfo::cache_drop`,
//! never guesses missing causes or costs, and tracks dismissal per session by
//! the measured `at` anchor.
use gpui::{Context, Div, FontWeight, MouseButton, Role, div, prelude::*, px};

use crate::{
    Workbench,
    host::live::Status,
    session::{CacheDropReason, PromptCacheDrop},
    settings::TokenUnit,
    ui::{Theme, col, icon, row},
};

const MAX_DISMISSED_SESSIONS: usize = 64;
const NARROW_NOTICE_WIDTH: f32 = 420.;

#[derive(Default)]
pub(super) struct State {
    // Stores `(session_key, dismissed_at)` in LRU order so dismissal stays
    // scoped to the exact session and `at` anchor without growing unbounded.
    dismissed: Vec<(String, i64)>,
}

impl State {
    pub(super) fn dismissed_at(&self, session_key: &str) -> Option<i64> {
        self.dismissed
            .iter()
            .rev()
            .find(|(key, _)| key == session_key)
            .map(|(_, at)| *at)
    }

    pub(super) fn dismiss(&mut self, session_key: &str, at: i64) {
        if session_key.is_empty() || at <= 0 {
            return;
        }
        self.dismissed.retain(|(key, _)| key != session_key);
        self.dismissed.push((session_key.to_owned(), at));
        if self.dismissed.len() > MAX_DISMISSED_SESSIONS {
            let extra = self.dismissed.len() - MAX_DISMISSED_SESSIONS;
            self.dismissed.drain(..extra);
        }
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

pub(super) fn should_show(input: Visibility<'_>) -> Option<&PromptCacheDrop> {
    if !input.live_mode
        || !input.enabled
        || input.archived
        || input.is_draft
        || input.running
        || input.waiting
        || matches!(
            input.status,
            Some(Status::Starting | Status::Running | Status::AwaitingPermission)
        )
    {
        return None;
    }
    input.session_key.filter(|k| !k.is_empty())?;
    let drop = input.drop.filter(|drop| drop.is_valid())?;
    (input.dismissed_at != Some(drop.at)).then_some(drop)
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
    pub(super) fn dismiss_cache_drop(&mut self, index: usize, at: i64, cx: &mut Context<Self>) {
        let Some(key) = self
            .sessions
            .get(index)
            .and_then(|session| session.live.session_key())
            .map(str::to_owned)
        else {
            return;
        };
        self.composer.cache_notice.dismiss(&key, at);
        cx.notify();
    }

    pub(super) fn cache_drop_tray(
        &self,
        index: usize,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let session = self.sessions.get(index)?;
        let key = session.live.session_key();
        let dismissed_at = key.and_then(|k| self.composer.cache_notice.dismissed_at(k));
        let drop = should_show(Visibility {
            live_mode: self.live.is_some() && !self.demo,
            enabled: self.settings.prompt_cache_drop_notice,
            drop: session.host_info.cache_drop.as_ref(),
            session_key: key,
            running: session.running,
            waiting: session.waiting,
            status: session.host_info.status,
            archived: session.archived,
            is_draft: session.is_draft(),
            dismissed_at,
        })?;

        let t = self.theme;
        let narrow = width < NARROW_NOTICE_WIDTH;
        let at = drop.at;
        let glyph = if drop.reason == Some(CacheDropReason::Expired) {
            "Timer02Icon"
        } else {
            "Alert02Icon"
        };
        let (title, change, detail) = summary_lines(drop, t, self.settings.usage_token_unit);
        let dismiss_label = t.tr("Dismiss", "关闭");

        let dismiss = row()
            .id(("cache-drop-dismiss", index))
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
                this.dismiss_cache_drop(index, at, cx);
                cx.stop_propagation();
            }))
            .child(icon("Cancel01Icon", 12., t.c("composer-muted")));

        let card = row()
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
            .child(dismiss);

        Some(div().w_full().min_w_0().px(px(4.)).pt(px(4.)).child(card))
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
