//! On-demand, asynchronous image loader and LRU cache for the native GPUI Marketplace
//! (`crate::market_live::images`).
//!
//! Fetches only host-verified data URLs on demand via `"images.get"` / `"images.batch"`
//! on the `"market"` service, decodes and scales images on GPUI's background executor,
//! adapts transparent marks for light/dark themes, and exposes `&self` render helpers so
//! cards, rows, and detail hero tiles can replace `TileBrand` without mutating render signatures.

mod decode;
mod render;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use gpui::{Context, Div, Image};
use serde_json::{Value, json};

use crate::Workbench;
use crate::catalog::data::TileBrand;

use self::decode::{DecodeKind, DecodedAsset, decode_market_data_url};
use self::render::{
    default_slot_for_kind, render_avatar_preview_strip, render_screenshots_section,
    render_theme_preview_card,
};

#[allow(unused_imports)]
pub(crate) use self::render::{
    ResolvedTileImage, market_tile_kind_supports_image, render_market_tile_sized,
};

const MAX_CACHE_ENTRIES: usize = 128;
const MAX_CACHE_BYTES: usize = 24 * 1024 * 1024;
const MAX_BATCH_KEYS: usize = 8;
const MAX_IN_FLIGHT_BATCHES: usize = 2;
const MAX_QUEUED_KEYS: usize = 48;
const MAX_SCREENSHOTS_PER_LISTING: usize = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[allow(dead_code)]
pub(crate) enum AvatarPreviewState {
    #[default]
    Idle,
    Working,
    Needs,
    Paused,
    Done,
}

impl AvatarPreviewState {
    fn as_wire(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working => "working",
            Self::Needs => "needs",
            Self::Paused => "paused",
            Self::Done => "done",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ImageSlot {
    Icon,
    ThemeImage,
    Avatar {
        avatar_id: Option<String>,
        state: AvatarPreviewState,
    },
    Screenshot(usize),
}

impl ImageSlot {
    fn decode_kind(&self) -> DecodeKind {
        match self {
            Self::Icon => DecodeKind::Icon,
            Self::ThemeImage => DecodeKind::ThemeImage,
            Self::Avatar { .. } => DecodeKind::AvatarPreview,
            Self::Screenshot(_) => DecodeKind::Screenshot,
        }
    }

    fn is_theme(&self) -> bool {
        matches!(self, Self::ThemeImage)
    }

    fn to_wire_object(&self, id: &str, etag: Option<&str>) -> Value {
        let mut map = serde_json::Map::new();
        map.insert("id".into(), json!(id));
        match self {
            Self::Icon => {
                map.insert("slot".into(), json!("icon"));
            }
            Self::ThemeImage => {
                map.insert("slot".into(), json!("themeImage"));
            }
            Self::Avatar { avatar_id, state } => {
                map.insert("slot".into(), json!("avatar"));
                if let Some(av) = avatar_id {
                    map.insert("avatarId".into(), json!(av));
                }
                map.insert("state".into(), json!(state.as_wire()));
            }
            Self::Screenshot(index) => {
                map.insert("slot".into(), json!("screenshot"));
                map.insert("index".into(), json!(*index));
            }
        }
        if let Some(tag) = etag {
            map.insert("ifNoneMatch".into(), json!(tag));
        }
        Value::Object(map)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ImageKey {
    pub(crate) id: String,
    pub(crate) slot: ImageSlot,
}

impl ImageKey {
    pub(crate) fn new(id: impl Into<String>, slot: ImageSlot) -> Self {
        Self {
            id: id.into(),
            slot,
        }
    }
}

#[derive(Clone)]
struct CachedEntry {
    asset: DecodedAsset,
    etag: Option<String>,
    last_used: u64,
}

#[derive(Default)]
pub(crate) struct State {
    bound_row: Option<usize>,
    generation: u64,
    tick: Cell<u64>,
    cache: RefCell<HashMap<ImageKey, CachedEntry>>,
    cache_bytes: usize,
    misses: HashSet<ImageKey>,
    in_flight_rpc: HashSet<ImageKey>,
    in_flight_decode: HashSet<ImageKey>,
    pending_batches: HashMap<(usize, u32), Vec<ImageKey>>,
    queued: RefCell<VecDeque<ImageKey>>,
    queued_set: RefCell<HashSet<ImageKey>>,
    flush_scheduled: Cell<bool>,
}

impl State {
    /// Clears all cached/in-flight image state (call when switching active host/workspace).
    #[allow(dead_code)]
    pub(crate) fn reset(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.bound_row = None;
        self.cache.borrow_mut().clear();
        self.cache_bytes = 0;
        self.misses.clear();
        self.in_flight_rpc.clear();
        self.in_flight_decode.clear();
        self.pending_batches.clear();
        self.queued.borrow_mut().clear();
        self.queued_set.borrow_mut().clear();
        self.flush_scheduled.set(false);
    }

    /// Clears negative-miss entries so newly recorded community/plugin lists can load icons.
    #[allow(dead_code)]
    pub(crate) fn invalidate_misses(&mut self) {
        self.misses.clear();
    }

    /// Drops cached and missed entries for one item id (e.g. after updating/uninstalling a plugin).
    #[allow(dead_code)]
    pub(crate) fn invalidate_id(&mut self, id: &str) {
        let mut cache_bytes = self.cache_bytes;
        self.cache.borrow_mut().retain(|k, entry| {
            if k.id == id {
                cache_bytes = cache_bytes.saturating_sub(entry.asset.estimated_bytes);
                false
            } else {
                true
            }
        });
        self.cache_bytes = cache_bytes;
        self.misses.retain(|k| k.id != id);
    }

    #[allow(dead_code)]
    pub(crate) fn decoded_count(&self) -> usize {
        self.cache.borrow().len()
    }

    fn touch_and_clone_asset(&self, key: &ImageKey) -> Option<DecodedAsset> {
        let mut cache = self.cache.borrow_mut();
        let entry = cache.get_mut(key)?;
        let next_tick = self.tick.get().wrapping_add(1);
        self.tick.set(next_tick);
        entry.last_used = next_tick;
        Some(entry.asset.clone())
    }

    fn insert_decoded(&mut self, key: ImageKey, etag: Option<String>, asset: DecodedAsset) {
        let added = asset.estimated_bytes;
        let next_tick = self.tick.get().wrapping_add(1);
        self.tick.set(next_tick);

        let mut cache_bytes = self.cache_bytes;
        {
            let mut cache = self.cache.borrow_mut();
            if let Some(prev) = cache.insert(
                key.clone(),
                CachedEntry {
                    asset,
                    etag,
                    last_used: next_tick,
                },
            ) {
                cache_bytes = cache_bytes.saturating_sub(prev.asset.estimated_bytes);
            }
            cache_bytes = cache_bytes.saturating_add(added);

            // Evict least-recently-used entries when exceeding entry or byte budgets.
            while cache.len() > 1
                && (cache.len() > MAX_CACHE_ENTRIES || cache_bytes > MAX_CACHE_BYTES)
            {
                let oldest_key = cache
                    .iter()
                    .filter(|&(k, _)| k != &key)
                    .min_by_key(|(_, entry)| entry.last_used)
                    .map(|(k, _)| k.clone());
                let Some(evict) = oldest_key else {
                    break;
                };
                if let Some(removed) = cache.remove(&evict) {
                    cache_bytes = cache_bytes.saturating_sub(removed.asset.estimated_bytes);
                }
            }
        }
        self.cache_bytes = cache_bytes;
    }

    fn is_loading(&self, key: &ImageKey) -> bool {
        self.in_flight_rpc.contains(key)
            || self.in_flight_decode.contains(key)
            || self.queued_set.borrow().contains(key)
    }

    fn enqueue_key(&self, key: ImageKey) -> bool {
        if self.misses.contains(&key)
            || self.in_flight_rpc.contains(&key)
            || self.in_flight_decode.contains(&key)
            || self.cache.borrow().contains_key(&key)
        {
            return false;
        }
        let mut qset = self.queued_set.borrow_mut();
        if !qset.insert(key.clone()) {
            return false;
        }
        let mut q = self.queued.borrow_mut();
        // Bound pending fetch queue so rapid scrolling prioritizes visible viewport items
        // instead of building an off-screen decode backlog.
        while q.len() >= MAX_QUEUED_KEYS {
            if let Some(evicted) = q.pop_front() {
                qset.remove(&evicted);
            } else {
                break;
            }
        }
        q.push_back(key);
        true
    }

    fn drain_batch(&mut self, max_items: usize) -> Vec<ImageKey> {
        let mut out = Vec::new();
        let mut q = self.queued.borrow_mut();
        let mut qset = self.queued_set.borrow_mut();
        while out.len() < max_items {
            let Some(key) = q.pop_front() else {
                break;
            };
            qset.remove(&key);
            if self.cache.borrow().contains_key(&key)
                || self.misses.contains(&key)
                || self.in_flight_rpc.contains(&key)
                || self.in_flight_decode.contains(&key)
            {
                continue;
            }
            out.push(key);
        }
        out
    }

    fn has_queued(&self) -> bool {
        !self.queued.borrow().is_empty()
    }
}

struct WireImageItem<'a> {
    found: bool,
    not_modified: bool,
    deferred: bool,
    etag: Option<&'a str>,
    data_url: Option<&'a str>,
}

fn parse_wire_image_item(val: &Value) -> Option<WireImageItem<'_>> {
    let obj = val.as_object()?;
    Some(WireImageItem {
        found: obj.get("found").and_then(Value::as_bool).unwrap_or(false),
        not_modified: obj
            .get("notModified")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        deferred: obj
            .get("deferred")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        etag: obj.get("etag").and_then(Value::as_str),
        data_url: obj.get("dataUrl").and_then(Value::as_str),
    })
}

fn parse_wire_image_items(val: &Value, single: bool) -> Vec<WireImageItem<'_>> {
    if single && val.get("results").is_none() {
        return parse_wire_image_item(val).into_iter().collect();
    }
    val.get("results")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(parse_wire_image_item).collect())
        .unwrap_or_default()
}

impl Workbench {
    fn schedule_market_image_fetch(&self, key: ImageKey, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if !self.live_market.images.enqueue_key(key) {
            return;
        }
        if !self.live_market.images.flush_scheduled.replace(true) {
            let view = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = view.update(cx, |this, cx| this.flush_market_image_queue(cx));
            });
        }
    }

    fn flush_market_image_queue(&mut self, cx: &mut Context<Self>) {
        self.live_market.images.flush_scheduled.set(false);
        if self.live.is_none() || !self.services_ready() {
            return;
        }

        let active_row = self.active;
        if self.live_market.images.bound_row.is_some()
            && self.live_market.images.bound_row != Some(active_row)
        {
            self.live_market.images.reset();
        }
        self.live_market.images.bound_row = Some(active_row);

        while self.live_market.images.pending_batches.len() < MAX_IN_FLIGHT_BATCHES {
            let batch = self.live_market.images.drain_batch(MAX_BATCH_KEYS);
            if batch.is_empty() {
                break;
            }
            let payload = if batch.len() == 1 {
                let key = &batch[0];
                let etag = self
                    .live_market
                    .images
                    .cache
                    .borrow()
                    .get(key)
                    .and_then(|e| e.etag.clone());
                let mut obj = key.slot.to_wire_object(&key.id, etag.as_deref());
                if let Some(map) = obj.as_object_mut() {
                    map.insert("action".into(), json!("images.get"));
                }
                obj
            } else {
                let items: Vec<Value> = batch
                    .iter()
                    .map(|key| {
                        let etag = self
                            .live_market
                            .images
                            .cache
                            .borrow()
                            .get(key)
                            .and_then(|e| e.etag.clone());
                        key.slot.to_wire_object(&key.id, etag.as_deref())
                    })
                    .collect();
                json!({
                    "action": "images.batch",
                    "items": items,
                })
            };

            if let Some(token) = self.send_service("market", active_row, payload, cx) {
                for key in &batch {
                    self.live_market.images.in_flight_rpc.insert(key.clone());
                }
                self.live_market
                    .images
                    .pending_batches
                    .insert((active_row, token), batch);
            } else {
                // Re-queue if transport is temporarily unavailable.
                for key in batch {
                    self.live_market.images.enqueue_key(key);
                }
                break;
            }
        }
    }

    /// Consumes responses for `"images.get"` and `"images.batch"` issued by this module.
    /// Returns `true` only when `(id, token)` belongs to `self.live_market.images`.
    pub(crate) fn receive_market_images(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(keys) = self.live_market.images.pending_batches.remove(&(id, token)) else {
            return false;
        };

        for key in &keys {
            self.live_market.images.in_flight_rpc.remove(key);
        }

        // Ignore responses arriving after workspace/host switch.
        if self.live_market.images.bound_row != Some(id) || self.active != id {
            return true;
        }

        let items = match result {
            Ok(val) => parse_wire_image_items(val, keys.len() == 1),
            Err(_) => Vec::new(),
        };

        let mut decode_jobs: Vec<(ImageKey, Option<String>, String, DecodeKind)> = Vec::new();
        let mut requeued = false;

        for (idx, key) in keys.into_iter().enumerate() {
            let Some(item) = items.get(idx) else {
                // Transient transport/parse error: do not poison negative misses cache.
                continue;
            };
            if item.deferred {
                if self.live_market.images.enqueue_key(key) {
                    requeued = true;
                }
                continue;
            }
            if !item.found {
                self.live_market.images.misses.insert(key);
                continue;
            }
            if item.not_modified {
                continue;
            }
            let Some(data_url) = item.data_url else {
                self.live_market.images.misses.insert(key);
                continue;
            };
            if self.live_market.images.in_flight_decode.insert(key.clone()) {
                let kind = key.slot.decode_kind();
                decode_jobs.push((
                    key,
                    item.etag.map(ToOwned::to_owned),
                    data_url.to_owned(),
                    kind,
                ));
            }
        }

        if !decode_jobs.is_empty() {
            let generation = self.live_market.images.generation;
            let row_id = id;
            let job_keys: Vec<ImageKey> =
                decode_jobs.iter().map(|(k, _, _, _)| k.clone()).collect();
            cx.spawn(async move |this, cx| {
                let decoded: Vec<(ImageKey, Option<String>, Option<DecodedAsset>)> = cx
                    .background_executor()
                    .spawn(async move {
                        decode_jobs
                            .into_iter()
                            .map(|(key, etag, url, kind)| {
                                let asset = decode_market_data_url(&url, kind);
                                (key, etag, asset)
                            })
                            .collect()
                    })
                    .await;

                let _ = this.update(cx, |this, cx| {
                    for key in job_keys {
                        this.live_market.images.in_flight_decode.remove(&key);
                    }
                    if this.live_market.images.generation != generation
                        || this.live_market.images.bound_row != Some(row_id)
                        || this.active != row_id
                    {
                        return;
                    }
                    let mut changed = false;
                    for (key, etag, asset) in decoded {
                        if let Some(decoded_asset) = asset {
                            this.live_market
                                .images
                                .insert_decoded(key, etag, decoded_asset);
                            changed = true;
                        } else {
                            this.live_market.images.misses.insert(key);
                        }
                    }
                    if changed {
                        cx.notify();
                    }
                });
            })
            .detach();
        }

        if requeued || self.live_market.images.has_queued() {
            self.flush_market_image_queue(cx);
        }

        true
    }

    /// Clears negative-miss markers after a fresh Marketplace overview/discover/detail load
    /// so items whose images arrived in the new host response can render immediately.
    #[allow(dead_code)]
    pub(crate) fn invalidate_market_image_misses(&mut self, cx: &mut Context<Self>) {
        if !self.live_market.images.misses.is_empty() {
            self.live_market.images.invalidate_misses();
            cx.notify();
        }
    }

    /// Resolves a tile image for `image_id` and item `kind` (`"agent-plugin"`, `"plugin"`,
    /// `"theme"`, `"avatar-pack"`, etc.), queuing an asynchronous on-demand fetch if not yet cached.
    /// Takes `&self` so card and row builders (`MarketEntryView`) can call it directly during render.
    pub(crate) fn resolve_market_tile_image(
        &self,
        image_id: &str,
        kind: &str,
        cx: &mut Context<Self>,
    ) -> Option<ResolvedTileImage> {
        if image_id.is_empty() || !market_tile_kind_supports_image(kind) {
            return None;
        }
        let slot = default_slot_for_kind(kind);
        self.resolve_market_image_slot(image_id, slot, cx)
    }

    /// Resolves an explicit `ImageSlot` for `image_id` and queues an on-demand fetch on miss.
    pub(crate) fn resolve_market_image_slot(
        &self,
        image_id: &str,
        slot: ImageSlot,
        cx: &mut Context<Self>,
    ) -> Option<ResolvedTileImage> {
        if image_id.is_empty() {
            return None;
        }
        let is_theme = slot.is_theme();
        let key = ImageKey::new(image_id, slot);
        if let Some(asset) = self.live_market.images.touch_and_clone_asset(&key) {
            return Some(ResolvedTileImage::from_asset(&asset, is_theme));
        }
        self.schedule_market_image_fetch(key, cx);
        None
    }

    /// Drop-in replacement for `item_tile_sized(fallback, box_sz, self.theme)` on `&self`.
    /// Works seamlessly at every Marketplace size (30px, 40px, 48px, 52px, 64px).
    pub(crate) fn market_tile_sized(
        &self,
        image_id: Option<&str>,
        kind: &str,
        fallback: TileBrand,
        box_sz: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let resolved = image_id.and_then(|id| self.resolve_market_tile_image(id, kind, cx));
        render_market_tile_sized(resolved.as_ref(), fallback, box_sz, self.theme)
    }

    /// Drop-in replacement for `item_tile(fallback, big, self.theme)` (`64px` when `big`, `40px` otherwise).
    #[allow(dead_code)]
    pub(crate) fn market_tile(
        &self,
        image_id: Option<&str>,
        kind: &str,
        fallback: TileBrand,
        big: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        self.market_tile_sized(image_id, kind, fallback, if big { 64. } else { 40. }, cx)
    }

    /// Renders a tile for an explicit slot (e.g. a specific avatar character/state or `ThemeImage`).
    #[allow(dead_code)]
    pub(crate) fn market_tile_for_slot(
        &self,
        image_id: &str,
        slot: ImageSlot,
        fallback: TileBrand,
        box_sz: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let resolved = self.resolve_market_image_slot(image_id, slot, cx);
        render_market_tile_sized(resolved.as_ref(), fallback, box_sz, self.theme)
    }

    /// Renders the wide theme preview card (`themeImage`) for a community theme detail page.
    #[allow(dead_code)]
    pub(crate) fn render_market_theme_preview(
        &self,
        listing_id: &str,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if listing_id.is_empty() {
            return None;
        }
        let key = ImageKey::new(listing_id, ImageSlot::ThemeImage);
        let asset = self.live_market.images.touch_and_clone_asset(&key);
        if asset.is_none() {
            self.schedule_market_image_fetch(key.clone(), cx);
        }
        let loading = self.live_market.images.is_loading(&key);
        render_theme_preview_card(asset.as_ref(), loading, narrow, self.theme)
    }

    /// Renders a compact horizontal strip of sample avatar previews for an `avatar-pack` card/detail.
    #[allow(dead_code)]
    pub(crate) fn render_market_avatar_preview_strip(
        &self,
        listing_id: &str,
        avatar_ids: &[String],
        tile_sz: f32,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if listing_id.is_empty() || avatar_ids.is_empty() {
            return None;
        }
        let mut resolved: Vec<(String, Option<Arc<Image>>)> = Vec::new();
        for avatar_id in avatar_ids.iter().take(4) {
            let key = ImageKey::new(
                listing_id,
                ImageSlot::Avatar {
                    avatar_id: Some(avatar_id.clone()),
                    state: AvatarPreviewState::Idle,
                },
            );
            let im = self
                .live_market
                .images
                .touch_and_clone_asset(&key)
                .map(|a| a.for_theme(self.theme.dark));
            if im.is_none() {
                self.schedule_market_image_fetch(key, cx);
            }
            resolved.push((avatar_id.clone(), im));
        }
        render_avatar_preview_strip(&resolved, tile_sz, self.theme)
    }

    /// Renders the responsive Screenshots section (`screenshots`) on a community listing detail page.
    #[allow(dead_code)]
    pub(crate) fn render_market_screenshots(
        &self,
        listing_id: &str,
        count: usize,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let clamped = count.min(MAX_SCREENSHOTS_PER_LISTING);
        if listing_id.is_empty() || clamped == 0 {
            return None;
        }
        let mut assets: Vec<(usize, Option<DecodedAsset>, bool)> = Vec::with_capacity(clamped);
        for index in 0..clamped {
            let key = ImageKey::new(listing_id, ImageSlot::Screenshot(index));
            let asset = self.live_market.images.touch_and_clone_asset(&key);
            if asset.is_none() {
                self.schedule_market_image_fetch(key.clone(), cx);
            }
            let loading = self.live_market.images.is_loading(&key);
            assets.push((index, asset, loading));
        }
        let refs: Vec<(usize, Option<&DecodedAsset>, bool)> = assets
            .iter()
            .map(|(idx, asset, loading)| (*idx, asset.as_ref(), *loading))
            .collect();
        render_screenshots_section(&refs, narrow, self.theme)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::ImageFormat;

    fn dummy_asset(bytes: usize) -> DecodedAsset {
        let img = Arc::new(Image::from_bytes(ImageFormat::Png, vec![0; 8]));
        DecodedAsset {
            light: img.clone(),
            dark: img,
            width: 64,
            height: 64,
            full_bleed: true,
            estimated_bytes: bytes,
        }
    }

    #[test]
    fn state_cache_evicts_lru_and_tracks_misses_and_invalidation() {
        let mut state = State::default();
        let k1 = ImageKey::new("p000000000001", ImageSlot::Icon);
        let k2 = ImageKey::new("p000000000002", ImageSlot::Icon);
        let k3 = ImageKey::new("p000000000003", ImageSlot::Icon);

        state.insert_decoded(
            k1.clone(),
            Some("aaaaaaaaaaaaaaaa".into()),
            dummy_asset(1024),
        );
        state.insert_decoded(
            k2.clone(),
            Some("bbbbbbbbbbbbbbbb".into()),
            dummy_asset(1024),
        );
        assert_eq!(state.decoded_count(), 2);

        // Touch k1 so k2 is older, then invalidate k2 by id.
        assert!(state.touch_and_clone_asset(&k1).is_some());
        state.invalidate_id("p000000000002");
        assert_eq!(state.decoded_count(), 1);
        assert!(state.touch_and_clone_asset(&k2).is_none());

        // Misses block re-queuing until invalidate_misses().
        state.misses.insert(k3.clone());
        assert!(!state.enqueue_key(k3.clone()));
        state.invalidate_misses();
        assert!(state.enqueue_key(k3.clone()));
        let drained = state.drain_batch(4);
        assert_eq!(drained, vec![k3]);
    }

    #[test]
    fn state_reset_increments_generation_and_clears_all_tables() {
        let mut state = State::default();
        let before = state.generation;
        let k = ImageKey::new("theme001", ImageSlot::ThemeImage);
        state.insert_decoded(k.clone(), None, dummy_asset(2048));
        state
            .misses
            .insert(ImageKey::new("missing", ImageSlot::Icon));
        state.reset();
        assert_eq!(state.generation, before.wrapping_add(1));
        assert_eq!(state.decoded_count(), 0);
        assert_eq!(state.cache_bytes, 0);
        assert!(state.misses.is_empty());
    }

    #[test]
    fn kind_filter_only_requests_visual_kinds() {
        assert!(market_tile_kind_supports_image("agent-plugin"));
        assert!(market_tile_kind_supports_image("plugin"));
        assert!(market_tile_kind_supports_image("theme"));
        assert!(market_tile_kind_supports_image("avatar-pack"));
        assert!(!market_tile_kind_supports_image("skill"));
        assert!(!market_tile_kind_supports_image("workflow"));
        assert!(!market_tile_kind_supports_image("mcp"));
    }

    #[test]
    fn queue_backpressure_keeps_newest_viewport_keys() {
        let mut state = State::default();
        for i in 0..(MAX_QUEUED_KEYS + 6) {
            assert!(state.enqueue_key(ImageKey::new(format!("p{i:012}"), ImageSlot::Icon)));
        }
        assert_eq!(state.queued.borrow().len(), MAX_QUEUED_KEYS);
        let first = state.drain_batch(1);
        assert_eq!(first, vec![ImageKey::new("p000000000006", ImageSlot::Icon)]);
    }

    #[test]
    fn byte_budget_evicts_lru_entries() {
        let mut state = State::default();
        let k1 = ImageKey::new("theme-1", ImageSlot::ThemeImage);
        let k2 = ImageKey::new("theme-2", ImageSlot::ThemeImage);
        let k3 = ImageKey::new("theme-3", ImageSlot::ThemeImage);
        let half = (MAX_CACHE_BYTES / 2) + 1024;
        state.insert_decoded(k1.clone(), None, dummy_asset(half));
        state.insert_decoded(k2.clone(), None, dummy_asset(half));
        assert_eq!(state.decoded_count(), 1);
        assert!(state.touch_and_clone_asset(&k2).is_some());
        state.insert_decoded(k3.clone(), None, dummy_asset(half));
        assert_eq!(state.decoded_count(), 1);
        assert!(state.touch_and_clone_asset(&k3).is_some());
    }

    #[test]
    fn borrowed_wire_parser_handles_single_and_batch_frames() {
        let single = json!({
            "action": "images.get",
            "found": true,
            "notModified": false,
            "etag": "0123456789abcdef",
            "dataUrl": "data:image/png;base64,AAAA"
        });
        let parsed = parse_wire_image_items(&single, true);
        assert_eq!(parsed.len(), 1);
        assert!(parsed[0].found);
        assert_eq!(parsed[0].etag, Some("0123456789abcdef"));

        let batch = json!({
            "action": "images.batch",
            "results": [
                { "found": true, "notModified": true, "etag": "1111111111111111", "dataUrl": null },
                { "found": true, "deferred": true, "dataUrl": null }
            ]
        });
        let parsed_batch = parse_wire_image_items(&batch, false);
        assert_eq!(parsed_batch.len(), 2);
        assert!(parsed_batch[0].not_modified);
        assert!(parsed_batch[1].deferred);
    }
}
