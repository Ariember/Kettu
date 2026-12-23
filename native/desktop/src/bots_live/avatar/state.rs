//! 5-state Bot avatar expression state machine (`idle`, `working`, `needs`, `paused`, `done`),
//! per-state asset key resolution, and state-aware avatar rendering matching upstream
//! `src/renderer/src/features/bots/bot-avatar.tsx`.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};

use gpui::{Div, FontWeight, Image, ObjectFit, SharedString, div, img, prelude::*, px};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    LiveBotAvatar, crop::AvatarCrop, picker::AvatarCropModalState, render_monogram_tile,
    render_origami_tile, svg::palette_tint_hex,
};
use crate::ui::Theme;

/// Duration of the `done` flourish after a Bot transitions from `running` to `idle` (`DONE_MS`).
pub(crate) const DONE_FLOURISH_MS: u64 = 1_800;

/// 5 expression states supported by Bot avatar packs and built-in figures.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum BotAvatarExpressionState {
    #[default]
    Idle,
    Working,
    Needs,
    Paused,
    Done,
}

impl BotAvatarExpressionState {
    pub(crate) const ALL: [Self; 5] = [
        Self::Idle,
        Self::Working,
        Self::Needs,
        Self::Paused,
        Self::Done,
    ];

    pub(crate) fn as_wire(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working => "working",
            Self::Needs => "needs",
            Self::Paused => "paused",
            Self::Done => "done",
        }
    }

    pub(crate) fn from_wire(raw: &str) -> Self {
        match raw {
            "working" => Self::Working,
            "needs" => Self::Needs,
            "paused" => Self::Paused,
            "done" => Self::Done,
            _ => Self::Idle,
        }
    }

    pub(crate) fn from_bot_status(status: &str) -> Self {
        match status {
            "running" => Self::Working,
            "needs_you" => Self::Needs,
            "paused" => Self::Paused,
            _ => Self::Idle,
        }
    }

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Idle => t.tr("Idle", "待机"),
            Self::Working => t.tr("Working", "工作中"),
            Self::Needs => t.tr("Needs you", "需处理"),
            Self::Paused => t.tr("Paused", "已暂停"),
            Self::Done => t.tr("Done", "已完成"),
        }
    }
}

#[derive(Clone, Debug)]
struct TrackedBotState {
    last_status: String,
    done_until_ms: Option<u64>,
}

/// Tracks per-Bot status transitions so `running -> idle` briefly shows `Done` for
/// `DONE_FLOURISH_MS` (1.8s), matching upstream `useFigureState`.
#[derive(Default, Debug)]
pub(crate) struct BotExpressionTracker {
    by_bot: HashMap<String, TrackedBotState>,
}

impl BotExpressionTracker {
    /// Updates tracked status for `bot_id` at `now_ms` and returns the effective expression state.
    pub(crate) fn observe(
        &mut self,
        bot_id: &str,
        status: &str,
        now_ms: u64,
    ) -> BotAvatarExpressionState {
        let entry = self
            .by_bot
            .entry(bot_id.to_owned())
            .or_insert_with(|| TrackedBotState {
                last_status: status.to_owned(),
                done_until_ms: None,
            });
        if entry.last_status != status {
            let finished_work = entry.last_status == "running" && status == "idle";
            entry.last_status = status.to_owned();
            entry.done_until_ms = if finished_work {
                Some(now_ms.saturating_add(DONE_FLOURISH_MS))
            } else {
                None
            };
        }
        if let Some(until) = entry.done_until_ms {
            if now_ms < until && status == "idle" {
                return BotAvatarExpressionState::Done;
            }
            entry.done_until_ms = None;
        }
        BotAvatarExpressionState::from_bot_status(status)
    }

    /// Pure read of the current expression state at `now_ms` without mutating state.
    pub(crate) fn state_for(
        &self,
        bot_id: &str,
        status: &str,
        now_ms: u64,
    ) -> BotAvatarExpressionState {
        if status == "idle"
            && let Some(entry) = self.by_bot.get(bot_id)
            && entry.done_until_ms.is_some_and(|until| now_ms < until)
        {
            return BotAvatarExpressionState::Done;
        }
        BotAvatarExpressionState::from_bot_status(status)
    }

    pub(crate) fn remove(&mut self, bot_id: &str) {
        self.by_bot.remove(bot_id);
    }

    /// Returns the soonest remaining delay (ms) until any Bot's `Done` flourish expires, so the
    /// UI can schedule a single one-shot timer instead of polling.
    pub(crate) fn next_done_expiry_ms(&self, now_ms: u64) -> Option<u64> {
        self.by_bot
            .values()
            .filter_map(|entry| entry.done_until_ms)
            .filter(|&until| until > now_ms)
            .map(|until| until - now_ms)
            .min()
    }

    #[allow(dead_code)] // Used by clear_on_disconnect and tests.
    pub(crate) fn clear(&mut self) {
        self.by_bot.clear();
    }
}

/// Pending concurrent `readAvatar` host request tracked by `AvatarRuntime`.
#[derive(Clone, Debug)]
pub(crate) struct AvatarStatePending {
    pub(crate) row_id: usize,
    pub(crate) bot_id: String,
    pub(crate) cache_key: String,
    pub(crate) tint_hex: Option<String>,
    pub(crate) crop: Option<AvatarCrop>,
}

/// Parameters describing which Bot avatar expression to fetch via `AvatarRuntime::plan_read`.
pub(crate) struct AvatarReadTarget<'a> {
    pub(crate) bot_id: &'a str,
    pub(crate) avatar: &'a LiveBotAvatar,
    pub(crate) mode: Option<&'a str>,
    pub(crate) state: BotAvatarExpressionState,
    pub(crate) resolved_file: Option<&'a str>,
    pub(crate) crop: Option<AvatarCrop>,
}

/// Ready-to-dispatch `readAvatar` service request generated by `AvatarRuntime::plan_read`.
#[derive(Clone, Debug)]
pub(crate) struct AvatarReadPlan {
    pub(crate) bot_id: String,
    pub(crate) cache_key: String,
    pub(crate) payload: Value,
    pub(crate) tint_hex: Option<String>,
    pub(crate) crop: Option<AvatarCrop>,
}

/// Unified runtime state for Bot avatar multi-state expression tracking, concurrent per-state
/// `readAvatar` deduplication & caching, theme-aware SVG tint keys, and the drag-crop modal.
/// Lives as `pub(crate) avatar: avatar::AvatarRuntime` in `bots_live::State`.
#[derive(Default)]
pub(crate) struct AvatarRuntime {
    pub(crate) expressions: BotExpressionTracker,
    pub(crate) preview_state: Option<BotAvatarExpressionState>,
    pub(crate) images: HashMap<String, Option<Arc<Image>>>,
    pub(crate) pending_reads: HashMap<u32, AvatarStatePending>,
    in_flight_keys: HashSet<String>,
    pub(crate) crop_modal: Option<AvatarCropModalState>,
}

impl AvatarRuntime {
    /// Updates the Bot's expression tracker from its latest host status and returns
    /// `(effective_expression, next_done_expiry_ms)`.
    pub(crate) fn sync_bot_status(
        &mut self,
        bot_id: &str,
        status: &str,
        now_ms: u64,
    ) -> (BotAvatarExpressionState, Option<u64>) {
        let state = self.expressions.observe(bot_id, status, now_ms);
        (state, self.expressions.next_done_expiry_ms(now_ms))
    }

    /// Returns the active expression state for a Bot, optionally honoring the settings inspector
    /// preview override (`preview_override = true` for the inspected Bot preview).
    pub(crate) fn effective_expression(
        &self,
        bot_id: &str,
        status: &str,
        preview_override: bool,
        now_ms: u64,
    ) -> BotAvatarExpressionState {
        if preview_override && let Some(preview) = self.preview_state {
            return preview;
        }
        self.expressions.state_for(bot_id, status, now_ms)
    }

    /// Builds a theme-aware cache key for a Bot avatar state. For `mode == "tinted"` packs, the
    /// dark/light flag is encoded so switching themes re-tints SVG `currentColor` cleanly.
    pub(crate) fn cache_key_for(
        bot_id: &str,
        avatar: &LiveBotAvatar,
        mode: Option<&str>,
        state: BotAvatarExpressionState,
        resolved_file: Option<&str>,
        dark: bool,
    ) -> String {
        let base = avatar.cache_key(bot_id);
        let key = state_avatar_cache_key(&base, state, resolved_file);
        if mode == Some("tinted") {
            format!("{key}:{}", if dark { "dark" } else { "light" })
        } else {
            key
        }
    }

    /// Looks up a cached state image, falling back to the Bot's `idle` image while a non-idle
    /// expression asset is still loading so avatars never flicker back to origami/monogram.
    pub(crate) fn cached_image_for(
        &self,
        primary_key: &str,
        idle_fallback_key: Option<&str>,
    ) -> Option<&Arc<Image>> {
        if let Some(Some(img)) = self.images.get(primary_key) {
            return Some(img);
        }
        if let Some(fallback) = idle_fallback_key
            && fallback != primary_key
            && let Some(Some(img)) = self.images.get(fallback)
        {
            return Some(img);
        }
        None
    }

    /// Plans a `readAvatar` service request for a Bot expression state if not already cached or
    /// in flight. Supports concurrent reads across multiple Bots and states.
    pub(crate) fn plan_read(
        &self,
        target: AvatarReadTarget<'_>,
        t: Theme,
    ) -> Option<AvatarReadPlan> {
        if !target.avatar.is_image {
            return None;
        }
        let cache_key = Self::cache_key_for(
            target.bot_id,
            target.avatar,
            target.mode,
            target.state,
            target.resolved_file,
            t.dark,
        );
        if self.images.contains_key(&cache_key) || self.in_flight_keys.contains(&cache_key) {
            return None;
        }
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("readAvatar"));
        payload.insert("botId".into(), json!(target.bot_id));
        payload.insert("state".into(), json!(target.state.as_wire()));
        if let Some(file) = target.resolved_file.filter(|f| !f.is_empty()) {
            payload.insert("file".into(), json!(file));
        }
        let tint_hex =
            (target.mode == Some("tinted")).then(|| palette_tint_hex(target.avatar.palette(), t));
        Some(AvatarReadPlan {
            bot_id: target.bot_id.to_owned(),
            cache_key,
            payload: Value::Object(payload),
            tint_hex,
            crop: target.crop,
        })
    }

    /// Registers a dispatched `readAvatar` token for deduplication and response routing.
    pub(crate) fn track_read(&mut self, token: u32, row_id: usize, plan: AvatarReadPlan) {
        self.in_flight_keys.insert(plan.cache_key.clone());
        self.pending_reads.insert(
            token,
            AvatarStatePending {
                row_id,
                bot_id: plan.bot_id,
                cache_key: plan.cache_key,
                tint_hex: plan.tint_hex,
                crop: plan.crop,
            },
        );
    }

    /// Consumes a pending `readAvatar` slot matching `(row_id, token)` if owned by `AvatarRuntime`.
    pub(crate) fn take_read_response(
        &mut self,
        row_id: usize,
        token: u32,
    ) -> Option<AvatarStatePending> {
        let matches_row = self
            .pending_reads
            .get(&token)
            .is_some_and(|p| p.row_id == row_id);
        if !matches_row {
            return None;
        }
        let pending = self.pending_reads.remove(&token)?;
        self.in_flight_keys.remove(&pending.cache_key);
        Some(pending)
    }

    /// Stores a decoded image (or `None` on decode failure) and releases its in-flight lock.
    pub(crate) fn record_decoded(&mut self, cache_key: String, image: Option<Arc<Image>>) {
        self.in_flight_keys.remove(&cache_key);
        self.images.insert(cache_key, image);
    }

    /// Drops cached avatar images for `bot_id` after upload, pack switch, or palette change.
    pub(crate) fn invalidate_bot(&mut self, bot_id: &str) {
        let prefix = format!("{bot_id}:");
        self.images.retain(|k, _| !k.starts_with(&prefix));
        self.in_flight_keys.retain(|k| !k.starts_with(&prefix));
    }

    /// Clears only in-flight `readAvatar` slots while preserving cached decoded images during
    /// transient offline states.
    pub(crate) fn clear_pending_for_offline(&mut self) {
        self.pending_reads.clear();
        self.in_flight_keys.clear();
    }

    /// Clears transient requests, drag-crop modal, and preview override when a host disconnects.
    #[allow(dead_code)] // Used by disconnect hooks and tests.
    pub(crate) fn clear_on_disconnect(&mut self) {
        self.pending_reads.clear();
        self.in_flight_keys.clear();
        self.preview_state = None;
        self.crop_modal = None;
        self.expressions.clear();
    }
}

/// Resolves the Bot avatar filename for a given expression state, falling back to the primary
/// `idle` file when the pack does not declare an asset for that state.
#[allow(dead_code)] // Utility for explicit state-file resolution tests and host adapters.
pub(crate) fn resolve_pack_state_file<'a>(
    state_files: &'a BTreeMap<String, String>,
    fallback_file: Option<&'a str>,
    state: BotAvatarExpressionState,
) -> Option<&'a str> {
    state_files
        .get(state.as_wire())
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            state_files
                .get("idle")
                .map(String::as_str)
                .filter(|s| !s.is_empty())
        })
        .or(fallback_file.filter(|s| !s.is_empty()))
}

/// Builds a deterministic cache key for per-state Bot avatar images.
pub(crate) fn state_avatar_cache_key(
    base_key: &str,
    state: BotAvatarExpressionState,
    resolved_file: Option<&str>,
) -> String {
    match resolved_file {
        Some(file) if !file.is_empty() => format!("{base_key}:{}:{file}", state.as_wire()),
        _ => format!("{base_key}:{}", state.as_wire()),
    }
}

/// Renders a Bot avatar with optional expression dimming (`paused`) and status indicator dot.
pub(crate) fn render_bot_avatar_with_state(
    avatar: &LiveBotAvatar,
    name: &str,
    raster: Option<&Arc<Image>>,
    expression: Option<BotAvatarExpressionState>,
    size_px: f32,
    t: Theme,
) -> Div {
    let palette = avatar.palette();
    let (bg, fg) = palette.colors(t);
    let radius = (size_px * 0.28).round();
    let expr = expression.unwrap_or(BotAvatarExpressionState::Idle);
    let paused = expr == BotAvatarExpressionState::Paused;

    let base = if let Some(image) = raster {
        div()
            .relative()
            .flex_none()
            .w(px(size_px))
            .h(px(size_px))
            .rounded(px(radius))
            .bg(bg)
            .border_1()
            .border_color(fg.opacity(0.18))
            .overflow_hidden()
            .when(paused, |el| el.opacity(0.65))
            .child(img(image.clone()).size_full().object_fit(ObjectFit::Cover))
    } else if avatar.kind == "monogram" {
        render_monogram_tile(palette, avatar.badge_name(name), size_px, t)
            .when(paused, |el| el.opacity(0.65))
    } else {
        let preset = avatar.preset();
        let initial: SharedString = name
            .trim()
            .chars()
            .next()
            .map(|ch| ch.to_uppercase().to_string())
            .unwrap_or_else(|| "B".to_string())
            .into();
        render_origami_tile(preset, palette, size_px, t)
            .when(paused, |el| el.opacity(0.65))
            .child(
                div()
                    .mt(px(size_px * 0.04))
                    .text_size(px((size_px * 0.36).round().max(9.5)))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(fg)
                    .child(initial),
            )
    };

    let dot_color = match expr {
        BotAvatarExpressionState::Needs => Some(t.c("tone-amber")),
        BotAvatarExpressionState::Working => Some(t.c("focus")),
        BotAvatarExpressionState::Paused => Some(t.c("shell-faint")),
        BotAvatarExpressionState::Done => Some(t.c("tone-green")),
        BotAvatarExpressionState::Idle => None,
    };

    if let Some(color) = dot_color
        && size_px >= 20.0
    {
        let dot_size = if size_px <= 24.0 {
            7.0
        } else if size_px <= 36.0 {
            8.5
        } else {
            10.0
        };
        div()
            .relative()
            .flex_none()
            .w(px(size_px))
            .h(px(size_px))
            .child(base)
            .child(
                div()
                    .absolute()
                    .right(px(-1.0))
                    .bottom(px(-1.0))
                    .w(px(dot_size))
                    .h(px(dot_size))
                    .rounded_full()
                    .bg(color)
                    .border_2()
                    .border_color(t.c("bg-app")),
            )
    } else {
        base
    }
}
