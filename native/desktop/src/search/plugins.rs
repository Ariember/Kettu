//! Live `search.source` plugin search integration for Ctrl+K global search.
//!
//! Aligns with upstream `features/search/use-plugin-results.ts` and
//! `features/slots/slot-items.ts`:
//! - Debounces queries (200 ms) per enabled `search.source` slot whose plugin has no
//!   missing required settings.
//! - Calls `market` service `views.slotSearch` with `{ pluginId, entryId, query }`
//!   (query capped to `PLUGIN_SEARCH_LIMITS.query = 500` chars).
//! - Renders each plugin's results in its own group (isolating per-source failures) and
//!   routes clicks to `open.view`, external `url`, or `Workbench::invoke_plugin_slot`.

use std::{
    collections::{BTreeMap, HashMap, HashSet, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    time::Duration,
};

use gpui::{Context, Task, Window};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Page, Workbench, actions::Overlay, market_live::slots::Entry as SlotEntry, ui::Theme};

use super::{
    Mode,
    global::{GlobalScope, GlobalTarget, LeadingVisual, SearchCandidate},
    index::{fold_str, matches_all_words},
};

const DEBOUNCE: Duration = Duration::from_millis(200);
pub(crate) const MAX_QUERY_CHARS: usize = 500;
const MAX_ROWS_PER_SOURCE: usize = 20;
const MAX_TITLE_CHARS: usize = 200;
const MAX_SUBTITLE_CHARS: usize = 300;
const MAX_ID_CHARS: usize = 160;
const MAX_URL_CHARS: usize = 2_000;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PluginSearchOpen {
    pub(super) view: String,
    #[serde(default)]
    pub(super) params: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PluginSearchRow {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) subtitle: Option<String>,
    pub(super) icon: Option<String>,
    pub(super) open: Option<PluginSearchOpen>,
    pub(super) url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PluginSearchError {
    pub(super) code: String,
    pub(super) detail: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PluginSearchAnswer {
    query: String,
    result: Result<Vec<PluginSearchRow>, PluginSearchError>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingSlotSearch {
    entry_key: String,
    query: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireSearchRow {
    id: String,
    title: String,
    #[serde(default)]
    subtitle: Option<String>,
    #[serde(default)]
    icon: Option<String>,
    #[serde(default)]
    open: Option<PluginSearchOpen>,
    #[serde(default)]
    url: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireSearchError {
    #[serde(default)]
    code: String,
    #[serde(default)]
    detail: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireSlotSearchResponse {
    #[serde(default)]
    action: String,
    ok: bool,
    #[serde(default)]
    rows: Vec<WireSearchRow>,
    #[serde(default)]
    error: Option<WireSearchError>,
}

#[derive(Default)]
pub(super) struct PluginSearchState {
    generation: u64,
    pub(super) revision: u64,
    asked_query: String,
    asked_keys: Vec<String>,
    debounce_task: Option<Task<()>>,
    pending: HashMap<(usize, u32), PendingSlotSearch>,
    answers: HashMap<String, PluginSearchAnswer>,
    pub(super) expanded_plugins: HashSet<String>,
}

impl PluginSearchState {
    pub(super) fn reset_for_open(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.asked_query.clear();
        self.asked_keys.clear();
        self.debounce_task = None;
        self.pending.clear();
        self.answers.clear();
        self.expanded_plugins.clear();
        self.revision = self.revision.wrapping_add(1);
    }

    pub(super) fn on_query_edited(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.debounce_task = None;
        self.pending.clear();
        self.expanded_plugins.clear();
        self.revision = self.revision.wrapping_add(1);
    }

    pub(super) fn clear_all(&mut self) {
        self.reset_for_open();
    }

    pub(super) fn expand_plugin(&mut self, plugin_id: String) {
        if self.expanded_plugins.insert(plugin_id) {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    fn apply_response(&mut self, id: usize, token: u32, result: &Result<Value, String>) -> bool {
        let Some(pending) = self.pending.remove(&(id, token)) else {
            return false;
        };
        if pending.query != self.asked_query {
            return true;
        }
        let parsed = parse_slot_search_result(result);
        self.answers.insert(
            pending.entry_key,
            PluginSearchAnswer {
                query: pending.query,
                result: parsed,
            },
        );
        self.revision = self.revision.wrapping_add(1);
        true
    }
}

pub(super) struct PluginGroup {
    pub(super) plugin_id: String,
    pub(super) plugin_name: String,
    pub(super) candidates: Vec<SearchCandidate>,
}

pub(super) fn truncate_query(raw: &str) -> String {
    raw.trim().chars().take(MAX_QUERY_CHARS).collect()
}

fn sanitize_line(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut prev_space = false;
    for ch in raw.chars() {
        let mapped = if ch.is_control() { ' ' } else { ch };
        if mapped.is_whitespace() {
            if !out.is_empty() && !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(mapped);
            prev_space = false;
        }
        if out.chars().count() >= max_chars {
            break;
        }
    }
    out.trim().to_owned()
}

fn sanitize_url(raw: Option<String>) -> Option<String> {
    let trimmed = raw?.trim().to_owned();
    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_URL_CHARS
        || trimmed.chars().any(char::is_control)
    {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        Some(trimmed)
    } else {
        None
    }
}

pub(super) fn plugin_view_icon_glyph(name: Option<&str>) -> Option<&'static str> {
    let icon = match name? {
        "alert" => "Alert02Icon",
        "bell" => "Notification01Icon",
        "branch" => "GitBranchIcon",
        "bug" => "Bug01Icon",
        "calendar" => "Calendar01Icon",
        "chart" => "ChartLineData01Icon",
        "check" => "Tick02Icon",
        "clock" => "Clock01Icon",
        "code" => "CodeIcon",
        "comment" => "Comment01Icon",
        "database" => "DatabaseIcon",
        "file" => "File01Icon",
        "flag" => "Flag01Icon",
        "folder" => "Folder01Icon",
        "globe" => "GlobeIcon",
        "info" => "InformationCircleIcon",
        "link" => "Link01Icon",
        "list" => "ListViewIcon",
        "lock" => "LockIcon",
        "mail" => "Mail01Icon",
        "play" => "PlayIcon",
        "plus" => "PlusSignIcon",
        "pull-request" => "GitPullRequestIcon",
        "reload" => "ArrowReloadHorizontalIcon",
        "rocket" => "RocketIcon",
        "search" => "Search01Icon",
        "settings" => "Settings02Icon",
        "sparkles" => "SparklesIcon",
        "star" => "StarIcon",
        "tag" => "Tag01Icon",
        "tool" => "Wrench01Icon",
        "trash" => "Delete02Icon",
        "user" => "UserIcon",
        _ => return None,
    };
    Some(icon)
}

fn parse_slot_search_result(
    result: &Result<Value, String>,
) -> Result<Vec<PluginSearchRow>, PluginSearchError> {
    let val = match result {
        Ok(v) => v,
        Err(code) => {
            return Err(PluginSearchError {
                code: code.clone(),
                detail: None,
            });
        }
    };
    let Ok(resp) = serde_json::from_value::<WireSlotSearchResponse>(val.clone()) else {
        return Err(PluginSearchError {
            code: "invalid_response".to_owned(),
            detail: None,
        });
    };
    if !resp.action.is_empty() && resp.action != "views.slotSearch" {
        return Err(PluginSearchError {
            code: "invalid_response".to_owned(),
            detail: None,
        });
    }
    if !resp.ok {
        let err = resp.error.unwrap_or(WireSearchError {
            code: "failed".to_owned(),
            detail: None,
        });
        let code = if err.code.trim().is_empty() {
            "failed".to_owned()
        } else {
            err.code
        };
        let detail = err
            .detail
            .map(|d| sanitize_line(&d, MAX_SUBTITLE_CHARS))
            .filter(|d| !d.is_empty());
        return Err(PluginSearchError { code, detail });
    }
    let mut rows = Vec::with_capacity(resp.rows.len().min(MAX_ROWS_PER_SOURCE));
    for raw in resp.rows.into_iter().take(MAX_ROWS_PER_SOURCE) {
        let id = sanitize_line(&raw.id, MAX_ID_CHARS);
        let title = sanitize_line(&raw.title, MAX_TITLE_CHARS);
        if id.is_empty() || title.is_empty() {
            continue;
        }
        let subtitle = raw
            .subtitle
            .map(|s| sanitize_line(&s, MAX_SUBTITLE_CHARS))
            .filter(|s| !s.is_empty());
        let open = raw.open.and_then(|o| {
            let view = sanitize_line(&o.view, MAX_ID_CHARS);
            (!view.is_empty()).then_some(PluginSearchOpen {
                view,
                params: o.params,
            })
        });
        let url = sanitize_url(raw.url);
        rows.push(PluginSearchRow {
            id,
            title,
            subtitle,
            icon: raw.icon,
            open,
            url,
        });
    }
    Ok(rows)
}

fn error_code_summary(code: &str, t: Theme) -> &'static str {
    match code {
        "timeout" => t.tr("Timed out", "请求超时"),
        "disabled" => t.tr("Plugin is disabled", "插件已停用"),
        "crashed" => t.tr("Plugin script stopped", "插件脚本异常退出"),
        "unavailable" => t.tr("Plugin is unavailable", "插件暂不可用"),
        "not_found" => t.tr("Search source not found", "未找到该搜索源"),
        _ => t.tr("Open plugin for details", "打开插件查看详情"),
    }
}

impl Workbench {
    pub(crate) fn clear_plugin_search(&mut self) {
        self.finder.plugins.clear_all();
        self.finder.global.invalidate();
    }

    fn ready_search_sources(&self) -> Vec<SlotEntry> {
        if self.live.is_none() || !self.services_ready() {
            return Vec::new();
        }
        self.plugin_slots("search.source")
            .filter(|entry| {
                self.live_market
                    .views
                    .surface_for(&entry.plugin_id)
                    .is_none_or(|s| s.missing_settings.is_empty())
            })
            .cloned()
            .collect()
    }

    pub(super) fn plugin_search_slots_stamp(&self) -> u64 {
        let mut h = DefaultHasher::new();
        for entry in self.ready_search_sources() {
            entry.key.hash(&mut h);
            entry.plugin_id.hash(&mut h);
            entry.plugin_name.hash(&mut h);
            entry.id.hash(&mut h);
            entry.title.hash(&mut h);
            entry.icon.hash(&mut h);
        }
        for entry in self.plugin_slots("sidebar.page") {
            entry.key.hash(&mut h);
            entry.plugin_id.hash(&mut h);
            entry.plugin_name.hash(&mut h);
            entry.id.hash(&mut h);
            entry.title.hash(&mut h);
            entry.description.hash(&mut h);
            entry.icon.hash(&mut h);
            entry.view.hash(&mut h);
        }
        for surface in &self.live_market.views.surfaces {
            surface.plugin_id.hash(&mut h);
            surface.title.hash(&mut h);
            surface.name.hash(&mut h);
            surface.enabled.hash(&mut h);
            surface.revision.hash(&mut h);
            for setting in &surface.settings {
                setting.key.hash(&mut h);
                setting.title.hash(&mut h);
                setting.description.hash(&mut h);
            }
            if !surface.enabled {
                continue;
            }
            for action in &surface.actions {
                action.id.hash(&mut h);
                action.title.hash(&mut h);
                action.description.hash(&mut h);
                action.icon.hash(&mut h);
            }
        }
        h.finish()
    }

    pub(super) fn sync_plugin_search_query(
        &mut self,
        raw_query: &str,
        composing: bool,
        scope: GlobalScope,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.live.is_none() || !self.services_ready() {
            if !self.finder.plugins.pending.is_empty()
                || self.finder.plugins.debounce_task.is_some()
            {
                self.finder.plugins.clear_all();
            }
            return false;
        }
        let asked = truncate_query(raw_query);
        if asked.is_empty() {
            if !self.finder.plugins.asked_query.is_empty()
                || !self.finder.plugins.answers.is_empty()
                || !self.finder.plugins.pending.is_empty()
                || self.finder.plugins.debounce_task.is_some()
            {
                self.finder.plugins.reset_for_open();
                self.finder.global.invalidate();
            }
            return false;
        }
        let sources = self.ready_search_sources();
        if sources.is_empty() {
            if !self.finder.plugins.pending.is_empty()
                || self.finder.plugins.debounce_task.is_some()
            {
                self.finder.plugins.clear_all();
            }
            return false;
        }
        if composing {
            return scope == GlobalScope::All
                && sources.iter().any(|entry| {
                    self.finder
                        .plugins
                        .answers
                        .get(&entry.key)
                        .is_none_or(|ans| ans.query != asked)
                });
        }
        let ready_keys: Vec<String> = sources.iter().map(|s| s.key.clone()).collect();
        if self.finder.plugins.asked_query != asked || self.finder.plugins.asked_keys != ready_keys
        {
            if self.finder.plugins.asked_query != asked {
                self.finder.plugins.expanded_plugins.clear();
            }
            self.finder.plugins.asked_query = asked.clone();
            self.finder.plugins.asked_keys = ready_keys.clone();
            self.finder.plugins.generation = self.finder.plugins.generation.wrapping_add(1);
            let generation = self.finder.plugins.generation;
            self.finder.plugins.pending.clear();
            let dispatch_sources: Vec<(String, String, String)> = sources
                .iter()
                .map(|s| (s.key.clone(), s.plugin_id.clone(), s.id.clone()))
                .collect();
            let asked_clone = asked.clone();
            self.finder.plugins.debounce_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(DEBOUNCE).await;
                let _ = this.update(cx, |app, cx| {
                    if app.finder.plugins.generation != generation
                        || app.overlay != Some(Overlay::Find(Mode::Global))
                        || app.live.is_none()
                        || !app.services_ready()
                    {
                        return;
                    }
                    app.finder.plugins.debounce_task = None;
                    let row_id = app.active;
                    let mut changed = false;
                    for (entry_key, plugin_id, entry_id) in dispatch_sources {
                        let payload = json!({
                            "action": "views.slotSearch",
                            "pluginId": plugin_id,
                            "entryId": entry_id,
                            "query": asked_clone,
                        });
                        if let Some(token) = app.send_service("market", row_id, payload, cx) {
                            app.finder.plugins.pending.insert(
                                (row_id, token),
                                PendingSlotSearch {
                                    entry_key,
                                    query: asked_clone.clone(),
                                },
                            );
                        } else {
                            app.finder.plugins.answers.insert(
                                entry_key,
                                PluginSearchAnswer {
                                    query: asked_clone.clone(),
                                    result: Err(PluginSearchError {
                                        code: "request_failed".to_owned(),
                                        detail: None,
                                    }),
                                },
                            );
                            changed = true;
                        }
                    }
                    if changed {
                        app.finder.plugins.revision = app.finder.plugins.revision.wrapping_add(1);
                        app.finder.global.invalidate();
                    }
                    cx.notify();
                });
            }));
        }
        scope == GlobalScope::All
            && ready_keys.iter().any(|key| {
                self.finder
                    .plugins
                    .answers
                    .get(key)
                    .is_none_or(|ans| ans.query != asked)
            })
    }

    /// Receives `market` service responses for `views.slotSearch` tokens owned by Search.
    /// Returns `true` if the token belonged to plugin search and was consumed.
    pub(crate) fn receive_search_plugin_sources(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if token == 0 {
            return false;
        }
        if !self.finder.plugins.apply_response(id, token, result) {
            return false;
        }
        self.finder.global.invalidate();
        cx.notify();
        true
    }

    pub(super) fn collect_plugin_groups(
        &self,
        raw_query: &str,
        words: &[String],
        t: Theme,
    ) -> Vec<PluginGroup> {
        if self.live.is_none() {
            return Vec::new();
        }
        let mut group_order: Vec<String> = Vec::new();
        let mut groups_by_plugin: HashMap<String, PluginGroup> = HashMap::new();

        fn ensure_group<'a>(
            order: &mut Vec<String>,
            by_plugin: &'a mut HashMap<String, PluginGroup>,
            plugin_id: &str,
            plugin_name: &str,
        ) -> &'a mut PluginGroup {
            by_plugin.entry(plugin_id.to_owned()).or_insert_with(|| {
                order.push(plugin_id.to_owned());
                let title = if plugin_name.trim().is_empty() {
                    plugin_id.to_owned()
                } else {
                    plugin_name.trim().to_owned()
                };
                PluginGroup {
                    plugin_id: plugin_id.to_owned(),
                    plugin_name: title,
                    candidates: Vec::new(),
                }
            })
        }

        // 1. Visible `sidebar.page` plugin pages (upstream `usePluginActionEntries` pages).
        for entry in self.plugin_slots("sidebar.page") {
            let plugin_title = self
                .live_market
                .views
                .surface_for(&entry.plugin_id)
                .map(|s| {
                    if s.title.trim().is_empty() {
                        s.name.as_str()
                    } else {
                        s.title.as_str()
                    }
                })
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(entry.plugin_name.as_str());
            let title = entry.title.trim();
            if title.is_empty() {
                continue;
            }
            let desc = entry
                .description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let folded_primary = fold_str(title);
            let folded_haystack =
                fold_str(&format!("{title} {} {plugin_title}", desc.unwrap_or("")));
            if !words.is_empty() && !matches_all_words(&folded_haystack, words) {
                continue;
            }
            let glyph = plugin_view_icon_glyph(entry.icon.as_deref())
                .or_else(|| {
                    entry.view.as_deref().and_then(|vid| {
                        self.live_market
                            .views
                            .surface_for(&entry.plugin_id)
                            .and_then(|s| s.views.iter().find(|v| v.id == vid))
                            .and_then(|v| plugin_view_icon_glyph(v.icon.as_deref()))
                    })
                })
                .unwrap_or("ListViewIcon");
            let group = ensure_group(
                &mut group_order,
                &mut groups_by_plugin,
                &entry.plugin_id,
                plugin_title,
            );
            group.candidates.push(SearchCandidate {
                kind: super::global::EntryKind::Action,
                visual: LeadingVisual::Glyph(glyph),
                title: title.to_owned(),
                meta: desc.map(str::to_owned),
                detail: None,
                trailing: Some(t.tr("Plugin page", "插件页面").to_owned()),
                shortcut: None,
                exact_terms: vec![folded_primary.clone()],
                folded_primary,
                folded_haystack,
                recency: 0,
                target: GlobalTarget::PluginSidebarPage(Box::new(entry.clone())),
            });
        }

        // 2. Declared runnable plugin actions from loaded plugin surfaces
        //    (upstream `usePluginActionEntries` actions).
        for surface in &self.live_market.views.surfaces {
            if !surface.enabled || surface.actions.is_empty() {
                continue;
            }
            let plugin_title = if surface.title.trim().is_empty() {
                surface.name.as_str()
            } else {
                surface.title.as_str()
            };
            for action in &surface.actions {
                let title = if action.title.trim().is_empty() {
                    action.id.trim()
                } else {
                    action.title.trim()
                };
                if title.is_empty() {
                    continue;
                }
                let desc = action
                    .description
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let folded_primary = fold_str(title);
                let folded_haystack =
                    fold_str(&format!("{title} {} {plugin_title}", desc.unwrap_or("")));
                if !words.is_empty() && !matches_all_words(&folded_haystack, words) {
                    continue;
                }
                let glyph = plugin_view_icon_glyph(action.icon.as_deref()).unwrap_or("FlashIcon");
                let group = ensure_group(
                    &mut group_order,
                    &mut groups_by_plugin,
                    &surface.plugin_id,
                    plugin_title,
                );
                group.candidates.push(SearchCandidate {
                    kind: super::global::EntryKind::Action,
                    visual: LeadingVisual::Glyph(glyph),
                    title: title.to_owned(),
                    meta: desc.map(str::to_owned),
                    detail: None,
                    trailing: Some(t.tr("Plugin action", "插件操作").to_owned()),
                    shortcut: None,
                    exact_terms: vec![folded_primary.clone()],
                    folded_primary,
                    folded_haystack,
                    recency: 0,
                    target: GlobalTarget::PluginDeclaredAction {
                        plugin_id: surface.plugin_id.clone(),
                        action_id: action.id.clone(),
                        title: title.to_owned(),
                    },
                });
            }
        }

        // 3. Dynamic `search.source` results for a non-empty query.
        let asked = truncate_query(raw_query);
        if !asked.is_empty() {
            let sources = self.ready_search_sources();
            for entry in sources {
                let Some(answer) = self.finder.plugins.answers.get(&entry.key) else {
                    continue;
                };
                if answer.query != asked {
                    continue;
                }
                let group = ensure_group(
                    &mut group_order,
                    &mut groups_by_plugin,
                    &entry.plugin_id,
                    &entry.plugin_name,
                );
                match &answer.result {
                    Err(err) => {
                        let failed_title = if t.zh {
                            format!("{} 搜索失败", group.plugin_name)
                        } else {
                            format!("{} search failed", group.plugin_name)
                        };
                        let meta = err
                            .detail
                            .clone()
                            .unwrap_or_else(|| error_code_summary(&err.code, t).to_owned());
                        group.candidates.push(SearchCandidate {
                            kind: super::global::EntryKind::Action,
                            visual: LeadingVisual::Glyph("Alert02Icon"),
                            title: failed_title,
                            meta: Some(meta),
                            detail: None,
                            trailing: Some(entry.title.clone()),
                            shortcut: None,
                            exact_terms: Vec::new(),
                            folded_primary: String::new(),
                            folded_haystack: String::new(),
                            recency: 0,
                            target: GlobalTarget::PluginHome(entry.plugin_id.clone()),
                        });
                    }
                    Ok(rows) => {
                        let fallback_glyph =
                            plugin_view_icon_glyph(entry.icon.as_deref()).unwrap_or("PuzzleIcon");
                        for row in rows {
                            let glyph = plugin_view_icon_glyph(row.icon.as_deref())
                                .unwrap_or(fallback_glyph);
                            group.candidates.push(SearchCandidate {
                                kind: super::global::EntryKind::Action,
                                visual: LeadingVisual::Glyph(glyph),
                                title: row.title.clone(),
                                meta: row.subtitle.clone(),
                                detail: None,
                                trailing: Some(entry.title.clone()),
                                shortcut: None,
                                exact_terms: Vec::new(),
                                folded_primary: String::new(),
                                folded_haystack: String::new(),
                                recency: 0,
                                target: GlobalTarget::PluginSearchResult {
                                    entry: Box::new(entry.clone()),
                                    row_id: row.id.clone(),
                                    open: row.open.clone(),
                                    url: row.url.clone(),
                                },
                            });
                        }
                    }
                }
            }
        }

        group_order
            .into_iter()
            .filter_map(|pid| {
                groups_by_plugin
                    .remove(&pid)
                    .filter(|g| !g.candidates.is_empty())
            })
            .collect()
    }

    /// Collects declared plugin settings across installed plugins (including disabled plugins),
    /// matching upstream `usePluginSettingEntries`.
    pub(super) fn collect_plugin_setting_candidates(
        &self,
        t: Theme,
        out: &mut Vec<SearchCandidate>,
    ) {
        if self.live.is_none() {
            return;
        }
        for (surf_ix, surface) in self.live_market.views.surfaces.iter().enumerate() {
            if surface.settings.is_empty() {
                continue;
            }
            let plugin_title = if surface.title.trim().is_empty() {
                surface.name.as_str()
            } else {
                surface.title.as_str()
            };
            let trailing = if t.zh {
                format!("{plugin_title} · 插件")
            } else {
                format!("{plugin_title} · Plugin")
            };
            for (set_ix, setting) in surface.settings.iter().enumerate() {
                let title = setting.title.trim();
                let key = setting.key.trim();
                if title.is_empty() || key.is_empty() {
                    continue;
                }
                let desc = setting
                    .description
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let folded_primary = fold_str(title);
                let folded_haystack = fold_str(&format!(
                    "{title} {} {plugin_title} {key}",
                    desc.unwrap_or("")
                ));
                out.push(SearchCandidate {
                    kind: super::global::EntryKind::Section,
                    visual: LeadingVisual::Glyph("PuzzleIcon"),
                    title: title.to_owned(),
                    meta: desc.map(str::to_owned),
                    detail: None,
                    trailing: Some(trailing.clone()),
                    shortcut: None,
                    exact_terms: vec![folded_primary.clone(), fold_str(key)],
                    folded_primary,
                    folded_haystack,
                    recency: 4_000 - surf_ix as i64 * 100 - set_ix as i64,
                    target: GlobalTarget::PluginSetting {
                        plugin_id: surface.plugin_id.clone(),
                        setting_key: key.to_owned(),
                    },
                });
            }
        }
    }

    pub(super) fn execute_plugin_sidebar_page(
        &mut self,
        entry: SlotEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss(window, cx);
        self.invoke_plugin_slot(entry, Value::Null, window, cx);
    }

    pub(super) fn execute_plugin_declared_action(
        &mut self,
        plugin_id: String,
        action_id: String,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss(window, cx);
        self.run_market_plugin_action(plugin_id, action_id, title, window, cx);
    }

    pub(super) fn execute_plugin_search_result(
        &mut self,
        entry: SlotEntry,
        row_id: String,
        open: Option<PluginSearchOpen>,
        url: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss(window, cx);
        if let Some(open) = open {
            self.navigate(Page::Marketplace, window, cx);
            self.open_market_view(entry.plugin_id, open.view, open.params, window, cx);
            return;
        }
        if let Some(url) = url {
            self.request_link(&url, window, cx);
            return;
        }
        self.invoke_plugin_slot(entry, json!({ "kind": "result", "id": row_id }), window, cx);
    }

    pub(super) fn open_plugin_search_home(
        &mut self,
        plugin_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss(window, cx);
        self.navigate(Page::Marketplace, window, cx);
        self.open_market_views(plugin_id, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_query_caps_at_500_chars_safely_for_unicode() {
        let long = "中".repeat(600);
        let cut = truncate_query(&format!("  {long}  "));
        assert_eq!(cut.chars().count(), MAX_QUERY_CHARS);
    }

    #[test]
    fn parse_slot_search_sanitizes_rows_bounds_count_and_filters_urls() {
        let mut raw_rows = Vec::new();
        for i in 0..25 {
            raw_rows.push(json!({
                "id": format!("row-{i}"),
                "title": format!("Item\n\t{i}"),
                "subtitle": "Sub\r\nline",
                "icon": "bug",
                "url": if i == 0 {
                    "https://example.com/issue/0"
                } else if i == 1 {
                    "javascript:alert(1)"
                } else {
                    "http://localhost:3000/ok"
                }
            }));
        }
        let payload = json!({
            "action": "views.slotSearch",
            "pluginId": "acme.tracker",
            "entryId": "issues",
            "ok": true,
            "rows": raw_rows,
        });
        let rows = parse_slot_search_result(&Ok(payload)).expect("valid rows");
        assert_eq!(rows.len(), MAX_ROWS_PER_SOURCE);
        assert_eq!(rows[0].title, "Item 0");
        assert_eq!(rows[0].subtitle.as_deref(), Some("Sub line"));
        assert_eq!(rows[0].url.as_deref(), Some("https://example.com/issue/0"));
        assert_eq!(rows[1].url, None);
        assert_eq!(rows[2].url.as_deref(), Some("http://localhost:3000/ok"));
    }

    #[test]
    fn apply_response_ignores_unrelated_and_stale_queries() {
        let mut state = PluginSearchState {
            asked_query: "alpha".to_owned(),
            ..Default::default()
        };
        state.pending.insert(
            (0, 10),
            PendingSlotSearch {
                entry_key: "plug/src".to_owned(),
                query: "alpha".to_owned(),
            },
        );
        state.pending.insert(
            (0, 11),
            PendingSlotSearch {
                entry_key: "plug/src".to_owned(),
                query: "old".to_owned(),
            },
        );

        assert!(!state.apply_response(0, 99, &Ok(json!({}))));
        assert!(state.answers.is_empty());

        let stale_ok = json!({
            "action": "views.slotSearch",
            "ok": true,
            "rows": [{ "id": "1", "title": "Stale" }]
        });
        assert!(state.apply_response(0, 11, &Ok(stale_ok)));
        assert!(state.answers.is_empty());

        let err_payload = json!({
            "action": "views.slotSearch",
            "ok": false,
            "error": { "code": "timeout", "detail": "backend slow" }
        });
        assert!(state.apply_response(0, 10, &Ok(err_payload)));
        let ans = state.answers.get("plug/src").expect("recorded answer");
        assert_eq!(ans.query, "alpha");
        assert_eq!(
            ans.result,
            Err(PluginSearchError {
                code: "timeout".to_owned(),
                detail: Some("backend slow".to_owned()),
            })
        );
    }
}
