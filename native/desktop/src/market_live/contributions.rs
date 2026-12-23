//! Installed plugin contributions controller & state for GPUI `--live` mode.
//! Bridges real host RPCs (`plugins.refs`, `plugins.mentionSearch`, `plugins.linkCard`,
//! `plugins.resources`) through `"market"` service actions prefixed with `"contributions."`,
//! exposing concrete `pub(crate)` entry points for the composer `@` mention menu, outgoing
//! draft mention refs, reply link cards, slash command suggestions, and resource browser.
pub(crate) mod model;
mod view;

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use gpui::{AnyElement, Context, Image, Task, Window};
use serde_json::{Value, json};

use crate::{Workbench, market_live::market_error_label};
use model::{
    ContributionError, ContributionLinkCard, ContributionMentionItem, ContributionRefSource,
    ContributionResource, LinkCardEntry, MAX_MENTION_QUERY_CHARS, MAX_MENTIONS_PER_MESSAGE,
    MatchedPluginLink, MentionGroupView, MentionSourceAnswer, PluginMentionRef, ResourceKind,
    active_draft_mentions, add_draft_mention, card_cache_key, decode_contribution_image,
    match_plugin_link, remove_mention_word_from_text, replace_mention_word_at,
    replace_trailing_mention,
};

const MENTION_DEBOUNCE_MS: u64 = 180;
const MAX_DECODED_CONTRIB_IMAGES: usize = 64;

enum DecodedImage {
    Pending,
    Ready(Arc<Image>),
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingToken {
    id: usize,
    token: u32,
}

#[derive(Clone, Debug)]
struct PendingMentionSearch {
    slot: PendingToken,
    source_key: String,
    query: String,
    generation: u64,
}

#[derive(Clone, Debug)]
struct PendingLinkCard {
    slot: PendingToken,
    cache_key: String,
    seq: u64,
}

#[derive(Default)]
pub(crate) struct State {
    bound_row: Option<usize>,
    pub(super) refs_loaded: bool,
    pub(super) refs_supported: bool,
    pub(super) refs: Vec<ContributionRefSource>,
    refs_pending: Option<PendingToken>,
    refs_dirty: bool,

    // Active composer `@` mention search state (debounced per source, independent failures).
    pub(super) active_mention_query: Option<String>,
    pub(super) settled_mention_query: Option<String>,
    mention_debounce_task: Option<Task<()>>,
    mention_search_gen: u64,
    mention_pending: Vec<PendingMentionSearch>,
    pub(super) mention_answers: HashMap<String, MentionSourceAnswer>,

    // Attached plugin mention refs per draft key (e.g. session id or active row key).
    pub(super) draft_mentions: HashMap<String, Vec<PluginMentionRef>>,

    // Link card cache keyed by `pluginId\nlinkId\nurl`, plus in-flight dedup.
    pub(super) link_cards: HashMap<String, LinkCardEntry>,
    link_card_seq: u64,
    link_card_pending: Vec<PendingLinkCard>,
    link_card_in_flight: HashMap<String, u64>,
    // Background-decoded `data:image/*` cache (media banners, thumbnails, footer/plugin icons).
    decoded_images: HashMap<String, DecodedImage>,

    // Enabled plugin resources (`commands`, `roles`, `themes`, `templates`).
    pub(super) resources_loaded: bool,
    pub(super) resources_supported: bool,
    resources_pending: Option<PendingToken>,
    resources_dirty: bool,
    pub(super) commands: Vec<ContributionResource>,
    pub(super) roles: Vec<ContributionResource>,
    pub(super) themes: Vec<ContributionResource>,
    pub(super) templates: Vec<ContributionResource>,
    pub(super) active_resource_kind: ResourceKind,
}

impl State {
    pub(super) fn is_refs_loading(&self) -> bool {
        self.refs_pending.is_some()
    }

    pub(super) fn is_resources_loading(&self) -> bool {
        self.resources_pending.is_some()
    }

    pub(crate) fn clear_mention_search_quiet(&mut self) {
        self.clear_mention_search();
    }

    fn clear_mention_search(&mut self) {
        self.active_mention_query = None;
        self.settled_mention_query = None;
        self.mention_debounce_task = None;
        self.mention_search_gen = self.mention_search_gen.wrapping_add(1);
        self.mention_pending.clear();
        self.mention_answers.clear();
    }

    fn invalidate_plugin_cards(&mut self, plugin_ids: &[String], drop_failed: bool) {
        if plugin_ids.is_empty() && !drop_failed {
            return;
        }
        let changed: HashSet<&str> = plugin_ids.iter().map(String::as_str).collect();
        self.link_cards.retain(|key, entry| {
            let pid = key.split('\n').next().unwrap_or("");
            if changed.contains(pid) {
                return false;
            }
            if drop_failed && matches!(entry, LinkCardEntry::Failed(_)) {
                return false;
            }
            true
        });
        if !changed.is_empty() {
            self.link_card_in_flight.retain(|key, _| {
                let pid = key.split('\n').next().unwrap_or("");
                !changed.contains(pid)
            });
            self.link_card_pending.retain(|p| {
                let pid = p.cache_key.split('\n').next().unwrap_or("");
                !changed.contains(pid)
            });
        }
    }

    pub(super) fn mention_groups(&self) -> Vec<MentionGroupView> {
        let Some(settled) = self.settled_mention_query.as_deref() else {
            return Vec::new();
        };
        let mut groups = Vec::new();
        for source in &self.refs {
            for decl in &source.mentions {
                let key = format!("{}\n{}", source.plugin_id, decl.id);
                let answer = self.mention_answers.get(&key);
                let searching = answer.is_none_or(|a| a.query != settled);
                groups.push(MentionGroupView {
                    plugin_id: source.plugin_id.clone(),
                    plugin_title: source.title.clone(),
                    plugin_icon: source.icon.clone(),
                    source_id: decl.id.clone(),
                    source_title: decl.title.clone(),
                    default_icon: decl.icon.clone(),
                    items: answer.map_or_else(Vec::new, |a| a.items.clone()),
                    truncated: answer.is_some_and(|a| a.truncated),
                    searching,
                    error: answer.and_then(|a| a.error.clone()),
                });
            }
        }
        groups
    }
}

impl Workbench {
    /// Ensures `plugins.refs` and `plugins.resources` have been loaded for the active host.
    /// Safe to call repeatedly; no-ops while already loaded or in flight.
    pub(crate) fn ensure_market_contributions_loaded(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if self.live_market.contributions.bound_row != Some(self.active) {
            // Contributions (`refs`, `link_cards`, `resources`) are host-scoped; only the
            // transient composer `@` search belongs to the active session row.
            self.live_market.contributions.clear_mention_search();
            self.live_market.contributions.bound_row = Some(self.active);
        }
        if !self.live_market.contributions.refs_loaded
            && !self.live_market.contributions.is_refs_loading()
        {
            self.request_market_contributions_refs(cx);
        }
        if !self.live_market.contributions.resources_loaded
            && !self.live_market.contributions.is_resources_loading()
        {
            self.request_market_contributions_resources(None, cx);
        }
    }

    pub(crate) fn request_market_contributions_refs(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if self.live_market.contributions.is_refs_loading() {
            self.live_market.contributions.refs_dirty = true;
            return;
        }
        let id = self.active;
        if let Some(token) =
            self.send_service("market", id, json!({ "action": "contributions.refs" }), cx)
        {
            self.live_market.contributions.bound_row = Some(id);
            self.live_market.contributions.refs_pending = Some(PendingToken { id, token });
            self.live_market.contributions.refs_dirty = false;
        }
    }

    pub(crate) fn request_market_contributions_resources(
        &mut self,
        kind: Option<ResourceKind>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if self.live_market.contributions.is_resources_loading() {
            self.live_market.contributions.resources_dirty = true;
            return;
        }
        let id = self.active;
        let payload = match kind {
            Some(k) => json!({ "action": "contributions.resources", "kind": k.as_wire() }),
            None => json!({ "action": "contributions.resources", "kind": "all" }),
        };
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.contributions.bound_row = Some(id);
            self.live_market.contributions.resources_pending = Some(PendingToken { id, token });
            self.live_market.contributions.resources_dirty = false;
            cx.notify();
        }
    }

    /// Updates the composer's active `@` mention query.
    /// Pass `None` when the mention popover closes (clears results immediately).
    /// Pass `Some("")` for immediate initial lookup, or `Some(q)` for 180ms debounced fan-out.
    pub(crate) fn sync_market_contributions_mention_query(
        &mut self,
        query: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let Some(raw_q) = query else {
            if self
                .live_market
                .contributions
                .active_mention_query
                .is_some()
            {
                self.live_market.contributions.clear_mention_search();
                cx.notify();
            }
            return;
        };
        self.ensure_market_contributions_loaded(cx);
        let q: String = raw_q.chars().take(MAX_MENTION_QUERY_CHARS).collect();
        if self
            .live_market
            .contributions
            .active_mention_query
            .as_deref()
            == Some(q.as_str())
        {
            return;
        }
        self.live_market.contributions.active_mention_query = Some(q.clone());
        self.live_market.contributions.mention_debounce_task = None;

        let has_sources = self
            .live_market
            .contributions
            .refs
            .iter()
            .any(|s| !s.mentions.is_empty());
        if !has_sources {
            return;
        }

        if q.is_empty() {
            self.dispatch_market_contributions_mention_search(q, cx);
        } else {
            let target_q = q;
            self.live_market.contributions.mention_debounce_task =
                Some(cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(MENTION_DEBOUNCE_MS))
                        .await;
                    let _ = this.update(cx, |app, cx| {
                        if app
                            .live_market
                            .contributions
                            .active_mention_query
                            .as_deref()
                            == Some(target_q.as_str())
                        {
                            app.dispatch_market_contributions_mention_search(target_q, cx);
                        }
                    });
                }));
        }
    }

    fn dispatch_market_contributions_mention_search(
        &mut self,
        query: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let next_gen = self
            .live_market
            .contributions
            .mention_search_gen
            .wrapping_add(1);
        self.live_market.contributions.mention_search_gen = next_gen;
        self.live_market.contributions.settled_mention_query = Some(query.clone());
        self.live_market.contributions.mention_pending.clear();

        let pairs: Vec<(String, String)> = self
            .live_market
            .contributions
            .refs
            .iter()
            .flat_map(|s| {
                s.mentions
                    .iter()
                    .map(move |m| (s.plugin_id.clone(), m.id.clone()))
            })
            .collect();

        let id = self.active;
        for (plugin_id, source) in pairs {
            if let Some(token) = self.send_service(
                "market",
                id,
                json!({
                    "action": "contributions.mentionSearch",
                    "pluginId": plugin_id,
                    "source": source,
                    "query": query,
                }),
                cx,
            ) {
                self.live_market
                    .contributions
                    .mention_pending
                    .push(PendingMentionSearch {
                        slot: PendingToken { id, token },
                        source_key: format!("{plugin_id}\n{source}"),
                        query: query.clone(),
                        generation: next_gen,
                    });
            }
        }
        cx.notify();
    }

    /// Returns current mention groups (with searching/error states) for composer `@` completion.
    pub(crate) fn market_contributions_mention_groups(&self) -> Vec<MentionGroupView> {
        self.live_market.contributions.mention_groups()
    }

    /// Looks up a previously decoded contribution image without mutating state.
    pub(crate) fn cached_contribution_image(
        &self,
        data_url: &str,
        max_w: u32,
        max_h: u32,
        square_crop: bool,
    ) -> Option<Arc<Image>> {
        let key = format!("{max_w}x{max_h}:{square_crop}:{data_url}");
        match self.live_market.contributions.decoded_images.get(&key) {
            Some(DecodedImage::Ready(img)) => Some(img.clone()),
            _ => None,
        }
    }

    /// Schedules off-UI-thread decoding of a `data:image/*` URL if not yet cached.
    pub(super) fn ensure_contribution_image_decoded(
        &mut self,
        data_url: &str,
        max_w: u32,
        max_h: u32,
        square_crop: bool,
        cx: &mut Context<Self>,
    ) -> Option<Arc<Image>> {
        if data_url.is_empty() {
            return None;
        }
        let key = format!("{max_w}x{max_h}:{square_crop}:{data_url}");
        match self.live_market.contributions.decoded_images.get(&key) {
            Some(DecodedImage::Ready(img)) => return Some(img.clone()),
            Some(DecodedImage::Pending | DecodedImage::Failed) => return None,
            None => {}
        }
        if self.live_market.contributions.decoded_images.len() >= MAX_DECODED_CONTRIB_IMAGES {
            self.live_market.contributions.decoded_images.clear();
        }
        self.live_market
            .contributions
            .decoded_images
            .insert(key.clone(), DecodedImage::Pending);
        let raw = data_url.to_owned();
        let background = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let decoded = background
                .spawn(async move { decode_contribution_image(&raw, max_w, max_h, square_crop) })
                .await;
            let _ = this.update(cx, |app, cx| {
                let entry = match decoded {
                    Some(img) => DecodedImage::Ready(img),
                    None => DecodedImage::Failed,
                };
                app.live_market
                    .contributions
                    .decoded_images
                    .insert(key, entry);
                cx.notify();
            });
        })
        .detach();
        None
    }

    /// Records a plugin mention for the active draft and returns `(updated_text, new_caret)`
    /// replacing the mid-sentence `@query` at `selection`.
    pub(crate) fn apply_market_contributions_mention_at(
        &mut self,
        plugin_id: String,
        source_id: String,
        item: ContributionMentionItem,
        text: &str,
        selection: Range<usize>,
        cx: &mut Context<Self>,
    ) -> Option<(String, usize)> {
        let draft_key = self.active_contributions_draft_key();
        let entry = self
            .live_market
            .contributions
            .draft_mentions
            .entry(draft_key)
            .or_default();
        let Some(word) = add_draft_mention(
            entry, text, plugin_id, source_id, item.id, item.title, &item.word,
        ) else {
            let msg = if self.theme.zh {
                format!("每条消息最多附加 {MAX_MENTIONS_PER_MESSAGE} 个插件引用。")
            } else {
                format!("A message can include at most {MAX_MENTIONS_PER_MESSAGE} plugin mentions.")
            };
            self.notice(msg, cx);
            return None;
        };
        let replaced = replace_mention_word_at(text, selection, &word).unwrap_or_else(|| {
            let next = replace_trailing_mention(text, &word);
            let end = next.len();
            (next, end)
        });
        self.live_market.contributions.clear_mention_search();
        Some(replaced)
    }

    pub(crate) fn peek_market_contributions_draft_mentions(
        &self,
        draft_key: &str,
        text: &str,
    ) -> Vec<PluginMentionRef> {
        let Some(list) = self.live_market.contributions.draft_mentions.get(draft_key) else {
            return Vec::new();
        };
        active_draft_mentions(list, text)
    }

    pub(crate) fn clear_market_contributions_draft_mentions(&mut self, draft_key: &str) {
        self.live_market
            .contributions
            .draft_mentions
            .remove(draft_key);
    }

    pub(crate) fn draft_key_for_session_row(&self, row_ix: usize) -> String {
        self.sessions
            .get(row_ix)
            .and_then(|s| s.live.session_key().map(str::to_owned))
            .unwrap_or_else(|| format!("row:{row_ix}"))
    }

    pub(crate) fn active_contributions_draft_key(&self) -> String {
        self.sessions
            .get(self.active)
            .and_then(|s| s.live.session_key().map(str::to_owned))
            .unwrap_or_else(|| format!("row:{}", self.active))
    }

    pub(super) fn remove_market_contributions_draft_mention(
        &mut self,
        draft_key: &str,
        word: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(list) = self
            .live_market
            .contributions
            .draft_mentions
            .get_mut(draft_key)
        {
            list.retain(|r| r.word != word);
        }
        let current = self.composer.value(cx);
        let updated = remove_mention_word_from_text(&current, word);
        if updated != current {
            self.composer.set_value(updated, window, cx);
        }
        cx.notify();
    }

    /// Restores plugin mentions if sending a message failed.
    pub(crate) fn restore_market_contributions_draft_mentions(
        &mut self,
        draft_key: &str,
        refs: Vec<PluginMentionRef>,
    ) {
        if refs.is_empty() {
            return;
        }
        let entry = self
            .live_market
            .contributions
            .draft_mentions
            .entry(draft_key.to_owned())
            .or_default();
        let existing_words: HashSet<String> = entry.iter().map(|r| r.word.clone()).collect();
        for item in refs {
            if !existing_words.contains(&item.word) && entry.len() < MAX_MENTIONS_PER_MESSAGE {
                entry.push(item);
            }
        }
    }

    /// Returns `(plugin_id, link_id, plugin_title)` if `url` matches any enabled plugin link pattern.
    pub(crate) fn market_contributions_match_link(&self, url: &str) -> Option<MatchedPluginLink> {
        match_plugin_link(&self.live_market.contributions.refs, url)
    }

    pub(super) fn request_market_contributions_link_card(
        &mut self,
        found: MatchedPluginLink,
        url: String,
        retry_failed: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let key = card_cache_key(&found.plugin_id, &found.link_id, &url);
        if self
            .live_market
            .contributions
            .link_card_in_flight
            .contains_key(&key)
        {
            return;
        }
        if let Some(existing) = self.live_market.contributions.link_cards.get(&key)
            && !(retry_failed && matches!(existing, LinkCardEntry::Failed(_)))
        {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "market",
            id,
            json!({
                "action": "contributions.linkCard",
                "pluginId": found.plugin_id,
                "link": found.link_id,
                "url": url,
            }),
            cx,
        ) {
            self.live_market.contributions.link_card_seq =
                self.live_market.contributions.link_card_seq.wrapping_add(1);
            let seq = self.live_market.contributions.link_card_seq;
            self.live_market
                .contributions
                .link_card_in_flight
                .insert(key.clone(), seq);
            self.live_market
                .contributions
                .link_cards
                .insert(key.clone(), LinkCardEntry::Loading);
            self.live_market
                .contributions
                .link_card_pending
                .push(PendingLinkCard {
                    slot: PendingToken { id, token },
                    cache_key: key,
                    seq,
                });
            cx.notify();
        }
    }

    /// Inserts a plugin slash command (e.g. `/triage `) into the active composer and focuses it.
    pub(crate) fn insert_market_contributions_command(
        &mut self,
        command: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cmd = command.trim();
        if cmd.is_empty() {
            return;
        }
        let prefixed = if cmd.starts_with('/') {
            format!("{cmd} ")
        } else {
            format!("/{cmd} ")
        };
        self.composer.set_value(prefixed, window, cx);
        self.composer.focus(window, cx);
        cx.notify();
    }

    /// Returns cached plugin resources for a specific kind (`commands`, `roles`, `themes`, `templates`).
    pub(crate) fn market_contributions_resources_of(
        &self,
        kind: ResourceKind,
    ) -> &[ContributionResource] {
        match kind {
            ResourceKind::Commands => &self.live_market.contributions.commands,
            ResourceKind::Roles => &self.live_market.contributions.roles,
            ResourceKind::Themes => &self.live_market.contributions.themes,
            ResourceKind::Templates => &self.live_market.contributions.templates,
        }
    }

    /// Consumes only responses matching pending `contributions.*` tokens or `contributions.*` push events.
    /// Returns `false` for all other market responses so `receive_market` handles them.
    pub(crate) fn receive_market_contributions(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if token == 0 {
            let Some(event) = result
                .as_ref()
                .ok()
                .and_then(|v| v.get("event").and_then(Value::as_str))
            else {
                return false;
            };
            if event == "contributions.changed" {
                if self.live_market.contributions.refs_loaded
                    || self.live_market.contributions.is_refs_loading()
                {
                    self.request_market_contributions_refs(cx);
                }
                if self.live_market.contributions.resources_loaded
                    || self.live_market.contributions.is_resources_loading()
                {
                    self.request_market_contributions_resources(None, cx);
                }
                cx.notify();
                return true;
            }
            return false;
        }

        if self
            .live_market
            .contributions
            .refs_pending
            .take_if(|p| p.id == id && p.token == token)
            .is_some()
        {
            if let Ok(val) = result {
                let supported = val
                    .get("supported")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                self.live_market.contributions.refs_supported = supported;
                self.live_market.contributions.refs_loaded = true;
                if let Ok(plugins) =
                    serde_json::from_value::<Vec<ContributionRefSource>>(val["plugins"].clone())
                {
                    for source in &plugins {
                        if let Some(icon_url) = source.icon.as_deref() {
                            self.ensure_contribution_image_decoded(icon_url, 28, 28, true, cx);
                        }
                    }
                    self.live_market.contributions.refs = plugins;
                }
                if let Ok(invalidated) =
                    serde_json::from_value::<Vec<String>>(val["invalidatedPluginIds"].clone())
                {
                    self.live_market
                        .contributions
                        .invalidate_plugin_cards(&invalidated, true);
                }
                // If the composer already has an open `@` query, re-dispatch search with fresh sources.
                if let Some(q) = self.live_market.contributions.active_mention_query.clone() {
                    self.dispatch_market_contributions_mention_search(q, cx);
                }
            }
            if self.live_market.contributions.refs_dirty {
                self.live_market.contributions.refs_dirty = false;
                self.request_market_contributions_refs(cx);
            }
            cx.notify();
            return true;
        }

        if let Some(pos) = self
            .live_market
            .contributions
            .mention_pending
            .iter()
            .position(|p| p.slot.id == id && p.slot.token == token)
        {
            let pending = self.live_market.contributions.mention_pending.remove(pos);
            if pending.generation == self.live_market.contributions.mention_search_gen {
                let answer = match result {
                    Ok(val) if val.get("ok").and_then(Value::as_bool) == Some(true) => {
                        let items = serde_json::from_value::<Vec<ContributionMentionItem>>(
                            val["items"].clone(),
                        )
                        .unwrap_or_default();
                        let truncated = val
                            .get("truncated")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        MentionSourceAnswer {
                            query: pending.query,
                            items,
                            truncated,
                            error: None,
                        }
                    }
                    Ok(val) => {
                        let error =
                            serde_json::from_value::<ContributionError>(val["error"].clone())
                                .unwrap_or_else(|_| ContributionError {
                                    code: "failed".to_owned(),
                                    detail: None,
                                });
                        MentionSourceAnswer {
                            query: pending.query,
                            items: Vec::new(),
                            truncated: false,
                            error: Some(error),
                        }
                    }
                    Err(code) => MentionSourceAnswer {
                        query: pending.query,
                        items: Vec::new(),
                        truncated: false,
                        error: Some(ContributionError {
                            code: code.clone(),
                            detail: None,
                        }),
                    },
                };
                self.live_market
                    .contributions
                    .mention_answers
                    .insert(pending.source_key, answer);
                cx.notify();
            }
            return true;
        }

        if let Some(pos) = self
            .live_market
            .contributions
            .link_card_pending
            .iter()
            .position(|p| p.slot.id == id && p.slot.token == token)
        {
            let pending = self.live_market.contributions.link_card_pending.remove(pos);
            let still_current = self
                .live_market
                .contributions
                .link_card_in_flight
                .get(&pending.cache_key)
                .copied()
                == Some(pending.seq);
            if still_current {
                self.live_market
                    .contributions
                    .link_card_in_flight
                    .remove(&pending.cache_key);
                let next_entry = match result {
                    Ok(val) if val.get("ok").and_then(Value::as_bool) == Some(true) => {
                        match serde_json::from_value::<ContributionLinkCard>(val["card"].clone()) {
                            Ok(card) => {
                                // Kick off background image decoding immediately upon arrival.
                                if let Some(media) = &card.media {
                                    let is_row = card.template == "media-row";
                                    let (mw, mh) = if is_row { (136, 136) } else { (480, 270) };
                                    self.ensure_contribution_image_decoded(
                                        &media.src, mw, mh, is_row, cx,
                                    );
                                }
                                if let Some(footer_img) =
                                    card.footer.as_ref().and_then(|f| f.image.as_deref())
                                {
                                    self.ensure_contribution_image_decoded(
                                        footer_img, 48, 48, true, cx,
                                    );
                                }
                                LinkCardEntry::Ready(Box::new(card))
                            }
                            Err(_) => LinkCardEntry::Failed(ContributionError {
                                code: "invalid".to_owned(),
                                detail: None,
                            }),
                        }
                    }
                    Ok(val) => {
                        let err = serde_json::from_value::<ContributionError>(val["error"].clone())
                            .unwrap_or_else(|_| ContributionError {
                                code: "failed".to_owned(),
                                detail: None,
                            });
                        LinkCardEntry::Failed(err)
                    }
                    Err(code) => LinkCardEntry::Failed(ContributionError {
                        code: code.clone(),
                        detail: None,
                    }),
                };
                self.live_market
                    .contributions
                    .link_cards
                    .insert(pending.cache_key, next_entry);
                cx.notify();
            }
            return true;
        }

        if self
            .live_market
            .contributions
            .resources_pending
            .take_if(|p| p.id == id && p.token == token)
            .is_some()
        {
            match result {
                Ok(val) => {
                    let supported = val
                        .get("supported")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    let kind_str = val.get("kind").and_then(Value::as_str).unwrap_or("all");
                    self.live_market.contributions.resources_supported = supported;
                    self.live_market.contributions.resources_loaded = true;
                    if matches!(kind_str, "all" | "commands")
                        && let Ok(list) = serde_json::from_value::<Vec<ContributionResource>>(
                            val["commands"].clone(),
                        )
                    {
                        self.live_market.contributions.commands = list;
                    }
                    if matches!(kind_str, "all" | "roles")
                        && let Ok(list) = serde_json::from_value::<Vec<ContributionResource>>(
                            val["roles"].clone(),
                        )
                    {
                        self.live_market.contributions.roles = list;
                    }
                    if matches!(kind_str, "all" | "themes")
                        && let Ok(list) = serde_json::from_value::<Vec<ContributionResource>>(
                            val["themes"].clone(),
                        )
                    {
                        self.live_market.contributions.themes = list;
                    }
                    if matches!(kind_str, "all" | "templates")
                        && let Ok(list) = serde_json::from_value::<Vec<ContributionResource>>(
                            val["templates"].clone(),
                        )
                    {
                        self.live_market.contributions.templates = list;
                    }
                }
                Err(code) => {
                    self.notice(market_error_label(code, self.theme), cx);
                }
            }
            if self.live_market.contributions.resources_dirty {
                self.live_market.contributions.resources_dirty = false;
                self.request_market_contributions_resources(None, cx);
            }
            cx.notify();
            return true;
        }

        false
    }

    /// Renders attached plugin mention chips above/below the composer for the active draft.
    pub(crate) fn render_market_contributions_draft_chips(
        &mut self,
        draft_key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.render_contributions_draft_chips_view(draft_key, window, cx)
    }

    /// Extracts matching plugin links from `reply_text`, lazily requests cards, and renders them.
    pub(crate) fn render_market_contributions_reply_links(
        &mut self,
        scope: usize,
        reply_text: &str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.render_contributions_reply_links_view(scope, reply_text, cx)
    }

    /// Renders a standalone browser/action panel for enabled plugin resources.
    pub(crate) fn render_market_contributions_resources_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.render_contributions_resources_panel_view(window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalidating_plugin_cards_drops_only_changed_and_failed() {
        let mut state = State::default();
        let k1 = card_cache_key("p1", "issue", "https://linear.app/a/1");
        let k2 = card_cache_key("p2", "pr", "https://github.com/a/b/pull/1");
        let k3 = card_cache_key("p2", "pr", "https://github.com/a/b/pull/2");
        state.link_cards.insert(
            k1.clone(),
            LinkCardEntry::Ready(Box::new(ContributionLinkCard {
                template: "summary".into(),
                label: None,
                end: None,
                title: "Issue 1".into(),
                subtitle: None,
                icon: None,
                badges: vec![],
                fields: vec![],
                body: None,
                media: None,
                footer: None,
            })),
        );
        state.link_cards.insert(
            k2.clone(),
            LinkCardEntry::Failed(ContributionError {
                code: "timeout".into(),
                detail: None,
            }),
        );
        state.link_cards.insert(
            k3.clone(),
            LinkCardEntry::Ready(Box::new(ContributionLinkCard {
                template: "reference".into(),
                label: Some("#2".into()),
                end: None,
                title: "PR 2".into(),
                subtitle: None,
                icon: None,
                badges: vec![],
                fields: vec![],
                body: None,
                media: None,
                footer: None,
            })),
        );

        state.invalidate_plugin_cards(&["p1".to_owned()], true);
        assert!(!state.link_cards.contains_key(&k1));
        assert!(!state.link_cards.contains_key(&k2));
        assert!(state.link_cards.contains_key(&k3));
    }

    #[test]
    fn pending_token_matching_is_strict() {
        let mut state = State {
            refs_pending: Some(PendingToken { id: 0, token: 7 }),
            ..State::default()
        };
        assert!(
            state
                .refs_pending
                .take_if(|p| p.id == 1 && p.token == 7)
                .is_none()
        );
        assert!(
            state
                .refs_pending
                .take_if(|p| p.id == 0 && p.token == 8)
                .is_none()
        );
        assert!(
            state
                .refs_pending
                .take_if(|p| p.id == 0 && p.token == 7)
                .is_some()
        );
    }

    #[test]
    fn clearing_mention_search_preserves_host_scoped_refs_and_cards() {
        let mut state = State {
            bound_row: Some(0),
            refs_loaded: true,
            refs_supported: true,
            active_mention_query: Some("eng".into()),
            settled_mention_query: Some("eng".into()),
            ..State::default()
        };
        let key = card_cache_key("p1", "issue", "https://linear.app/a/1");
        state.link_cards.insert(key.clone(), LinkCardEntry::Loading);
        state.clear_mention_search();
        assert!(state.active_mention_query.is_none());
        assert!(state.settled_mention_query.is_none());
        assert!(state.refs_loaded);
        assert!(state.link_cards.contains_key(&key));
    }
}
