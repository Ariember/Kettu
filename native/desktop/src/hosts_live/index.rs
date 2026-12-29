//! Multi-host workspace resource index cache, request scheduling, invalidation,
//! and lifecycle cleanup for connected remote hosts in the active workspace scope.
//!
//! Only remote hosts are fetched and rendered here; local workbench views stay
//! owned by the main thread. Background listings (`PageChannel::Background`) and
//! Global Search queries (`PageChannel::Search`) are stored under separate keys
//! so per-tab search queries and pagination never pollute sidebar/page caches.
mod view;

use std::collections::{HashMap, HashSet};

use gpui::{AnyElement, Context, Window};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::{
    HostConnState, HostItem, RelayProblem, StopReason,
    workspaces::{PairedHost, resolve_shown_host_ids},
};
use crate::{Workbench, actions::Overlay};

/// Compact sidebar fold threshold before showing an inline "Show all" control.
pub(super) const COMPACT_FOLD_LIMIT: usize = 12;

/// Bounded pagination cap when scanning an unopened remote host's `sessions` list
/// for a host-unspecified `kettu://session/<id>` deep link (20 * 60 = 1,200 sessions).
const MAX_DEEP_LINK_LOOKUP_PAGES: usize = 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RemoteSessionLookupOutcome {
    /// Located `session_id` on this online paired remote host.
    Found(String),
    /// Waiting on connecting paired remote hosts or in-flight `workspacePage` probes.
    Pending,
    /// All eligible paired remote hosts settled without a match and without errors.
    NotFound,
    /// All eligible paired remote hosts settled without a match, and at least one probe failed.
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum HostSessionProbe {
    InFlight {
        generation: Option<u64>,
        token: u32,
        pages_fetched: usize,
    },
    Settled {
        generation: Option<u64>,
        failed: bool,
    },
}

impl HostSessionProbe {
    fn generation(&self) -> Option<u64> {
        match *self {
            Self::InFlight { generation, .. } | Self::Settled { generation, .. } => generation,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DeepLinkSessionLookup {
    session_id: String,
    matched_host_id: Option<String>,
    probes: HashMap<String, HostSessionProbe>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SessionProbeRequest {
    host_id: String,
    generation: Option<u64>,
    cursor: Option<String>,
    pages_fetched: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CachedSessionsPageState {
    Exhausted,
    ContinueFrom(String),
    FetchFromStart,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum LookupReplyAction {
    NotOwned,
    Consumed,
    Continue(SessionProbeRequest),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WorkspaceKind {
    Sessions,
    Tasks,
    Routines,
    Artifacts,
    Bots,
    Plugins,
    Workflows,
    Conversations,
    Projects,
    Search,
    PluginResult,
}

impl WorkspaceKind {
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw {
            "sessions" => Some(Self::Sessions),
            "tasks" => Some(Self::Tasks),
            "routines" => Some(Self::Routines),
            "artifacts" => Some(Self::Artifacts),
            "bots" => Some(Self::Bots),
            "plugins" => Some(Self::Plugins),
            "workflows" => Some(Self::Workflows),
            "conversations" => Some(Self::Conversations),
            "projects" => Some(Self::Projects),
            "search" => Some(Self::Search),
            "plugin_result" => Some(Self::PluginResult),
            _ => None,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Sessions => "sessions",
            Self::Tasks => "tasks",
            Self::Routines => "routines",
            Self::Artifacts => "artifacts",
            Self::Bots => "bots",
            Self::Plugins => "plugins",
            Self::Workflows => "workflows",
            Self::Conversations => "conversations",
            Self::Projects => "projects",
            Self::Search => "search",
            Self::PluginResult => "plugin_result",
        }
    }

    pub(crate) fn supports_archived(self) -> bool {
        matches!(self, Self::Sessions | Self::Conversations | Self::Search)
    }

    pub(crate) fn is_navigable_target(self) -> bool {
        !matches!(self, Self::Search | Self::Conversations)
    }

    /// Kind passed to `open_workspace_target(..., id = "")` when opening a host header.
    pub(crate) fn open_host_kind(self) -> &'static str {
        match self {
            Self::PluginResult => Self::Plugins.as_str(),
            _ if self.is_navigable_target() => self.as_str(),
            _ => Self::Sessions.as_str(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum PageChannel {
    /// Sidebar & global page background listings (empty query).
    Background,
    /// Global Search overlay (`Overlay::Find`), isolated per `(host_id, kind, query)`.
    Search,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct HostViewKey {
    pub(super) host_id: String,
    pub(super) kind: WorkspaceKind,
    pub(super) channel: PageChannel,
}

impl HostViewKey {
    pub(super) fn new(
        host_id: impl Into<String>,
        kind: WorkspaceKind,
        channel: PageChannel,
    ) -> Self {
        Self {
            host_id: host_id.into(),
            kind,
            channel,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct PageKey {
    pub(super) host_id: String,
    pub(super) kind: WorkspaceKind,
    pub(super) channel: PageChannel,
    pub(super) query: String,
    pub(super) include_archived: bool,
}

impl PageKey {
    pub(super) fn new(
        host_id: impl Into<String>,
        kind: WorkspaceKind,
        channel: PageChannel,
        query: impl Into<String>,
    ) -> Self {
        Self::new_with_archived(host_id, kind, channel, query, false)
    }

    pub(super) fn new_with_archived(
        host_id: impl Into<String>,
        kind: WorkspaceKind,
        channel: PageChannel,
        query: impl Into<String>,
        include_archived: bool,
    ) -> Self {
        Self {
            host_id: host_id.into(),
            kind,
            channel,
            query: query.into(),
            include_archived: channel == PageChannel::Search
                && kind.supports_archived()
                && include_archived,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkspaceItem {
    pub(crate) id: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: Option<String>,
    #[serde(default)]
    pub(crate) project: Option<String>,
    #[serde(default)]
    pub(crate) status: Option<String>,
    #[serde(default)]
    pub(crate) unread: bool,
    #[serde(default)]
    pub(crate) archived: bool,
    #[serde(default)]
    pub(crate) updated_at: Option<i64>,
    #[serde(default)]
    pub(crate) target: Option<String>,
    #[serde(default)]
    pub(crate) plugin_id: Option<String>,
    #[serde(default)]
    pub(crate) entry_id: Option<String>,
    #[serde(default)]
    pub(crate) row_id: Option<String>,
    #[serde(default)]
    pub(crate) view: Option<String>,
    #[serde(default)]
    pub(crate) params: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub(crate) url: Option<String>,
    #[serde(default)]
    pub(crate) open_home: bool,
}

impl WorkspaceItem {
    pub(crate) fn resolved_target(&self, fallback: WorkspaceKind) -> &'static str {
        if let Some(target) = self.target.as_deref().and_then(WorkspaceKind::parse)
            && target.is_navigable_target()
        {
            return target.as_str();
        }
        fallback.open_host_kind()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkspacePageReply {
    action: String,
    host_id: String,
    kind: WorkspaceKind,
    #[serde(default)]
    items: Vec<WorkspaceItem>,
    #[serde(default)]
    next: Option<String>,
    #[serde(default)]
    total: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct PageCache {
    pub(super) generation: Option<u64>,
    pub(super) items: Vec<WorkspaceItem>,
    pub(super) next: Option<String>,
    pub(super) total: Option<usize>,
    pub(super) loaded: bool,
    pub(super) loading: bool,
    pub(super) loading_more: bool,
    pub(super) dirty: bool,
    pub(super) error: Option<String>,
}

impl PageCache {
    fn apply_page(&mut self, reply: WorkspacePageReply, append: bool) {
        if append {
            let mut seen: HashSet<String> = self.items.iter().map(|i| i.id.clone()).collect();
            for item in reply.items {
                if !item.id.is_empty() && seen.insert(item.id.clone()) {
                    self.items.push(item);
                }
            }
            if reply.total.is_some() {
                self.total = reply.total;
            }
        } else {
            let mut seen = HashSet::with_capacity(reply.items.len());
            self.items.clear();
            for item in reply.items {
                if !item.id.is_empty() && seen.insert(item.id.clone()) {
                    self.items.push(item);
                }
            }
            self.total = reply.total;
        }
        self.next = reply.next.filter(|c| !c.is_empty());
        self.loaded = true;
        self.loading = false;
        self.loading_more = false;
        self.dirty = false;
        self.error = None;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingPage {
    key: PageKey,
    cursor: Option<String>,
    generation: Option<u64>,
    stale: bool,
}

#[derive(Clone, Debug)]
pub(super) struct ScopedRemoteHost {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) platform: String,
    pub(super) online: bool,
    pub(super) state: HostConnState,
    pub(super) via: Option<String>,
    pub(super) stop_reason: Option<StopReason>,
    pub(super) relay_problem: Option<RelayProblem>,
    pub(super) last_online_at: Option<i64>,
    pub(super) generation: Option<u64>,
}

#[derive(Default)]
pub(crate) struct State {
    pub(super) pages: HashMap<PageKey, PageCache>,
    pending: HashMap<u32, PendingPage>,
    /// Tracks explicit user expand/collapse overrides per `(host_id, kind, channel)`.
    /// Online hosts default to expanded; offline hosts default to collapsed.
    expanded_overrides: HashMap<HostViewKey, bool>,
    /// Hosts whose compact `sessions` list is expanded beyond `COMPACT_FOLD_LIMIT`.
    expanded_all_rows: HashSet<String>,
    /// Active search `(query, include_archived)` per `(host_id, kind)` so stale intermediate
    /// typing queries or opposite archived-filter replies are pruned while background listings
    /// stay untouched.
    active_search_queries: HashMap<(String, WorkspaceKind), (String, bool)>,
    last_filter: Option<String>,
    /// Isolated remote-session probe for host-unspecified `kettu://session/<id>` links.
    /// Scanned across all paired remote hosts regardless of the sidebar's active filter.
    session_lookup: Option<DeepLinkSessionLookup>,
    cancelled_lookup_tokens: HashSet<u32>,
}

impl State {
    pub(crate) fn clear(&mut self) {
        self.pages.clear();
        self.pending.clear();
        self.expanded_overrides.clear();
        self.expanded_all_rows.clear();
        self.active_search_queries.clear();
        self.last_filter = None;
        self.session_lookup = None;
        self.cancelled_lookup_tokens.clear();
    }

    pub(crate) fn clear_session_lookup(&mut self) {
        if let Some(lookup) = self.session_lookup.take() {
            for probe in lookup.probes.into_values() {
                if let HostSessionProbe::InFlight { token, .. } = probe {
                    self.cancelled_lookup_tokens.insert(token);
                }
            }
        }
    }

    fn find_cached_session_host(
        &self,
        session_id: &str,
        online_gens: &HashMap<&str, Option<u64>>,
    ) -> Option<String> {
        for (key, page) in &self.pages {
            if online_gens.get(key.host_id.as_str()) != Some(&page.generation) {
                continue;
            }
            if page
                .items
                .iter()
                .any(|item| item.id == session_id && item.resolved_target(key.kind) == "sessions")
            {
                return Some(key.host_id.clone());
            }
        }
        None
    }

    fn plan_session_lookup(
        &mut self,
        session_id: &str,
        hosts: &[HostItem],
        self_device_id: Option<&str>,
        key_failed: bool,
    ) -> (RemoteSessionLookupOutcome, Vec<SessionProbeRequest>) {
        if key_failed {
            self.clear_session_lookup();
            return (RemoteSessionLookupOutcome::NotFound, Vec::new());
        }
        let eligible = eligible_deep_link_remote_hosts(hosts, self_device_id);
        let online_gens: HashMap<&str, Option<u64>> = eligible
            .iter()
            .filter(|h| h.online && h.state == HostConnState::Online)
            .map(|h| (h.id.as_str(), h.generation))
            .collect();

        if let Some(matched) = self.find_cached_session_host(session_id, &online_gens) {
            self.clear_session_lookup();
            return (RemoteSessionLookupOutcome::Found(matched), Vec::new());
        }

        if self
            .session_lookup
            .as_ref()
            .is_none_or(|lookup| lookup.session_id != session_id)
        {
            self.clear_session_lookup();
            self.session_lookup = Some(DeepLinkSessionLookup {
                session_id: session_id.to_owned(),
                matched_host_id: None,
                probes: HashMap::new(),
            });
        }

        if let Some(matched) = self
            .session_lookup
            .as_ref()
            .and_then(|lookup| lookup.matched_host_id.clone())
            && online_gens.contains_key(matched.as_str())
        {
            self.clear_session_lookup();
            return (RemoteSessionLookupOutcome::Found(matched), Vec::new());
        }

        let pages = &self.pages;
        let cancelled = &mut self.cancelled_lookup_tokens;
        let lookup = self.session_lookup.as_mut().unwrap();

        let mut stale_hosts = Vec::new();
        for (host_id, probe) in &lookup.probes {
            let valid = online_gens
                .get(host_id.as_str())
                .is_some_and(|&generation| generation == probe.generation());
            if !valid {
                if let HostSessionProbe::InFlight { token, .. } = *probe {
                    cancelled.insert(token);
                }
                stale_hosts.push(host_id.clone());
            }
        }
        for host_id in stale_hosts {
            lookup.probes.remove(&host_id);
        }
        if lookup
            .matched_host_id
            .as_deref()
            .is_some_and(|id| !online_gens.contains_key(id))
        {
            lookup.matched_host_id = None;
        }

        let mut has_connecting = false;
        let mut has_in_flight = false;
        let mut any_failed = false;
        let mut to_request = Vec::new();

        for host in &eligible {
            if !host.online && host.state == HostConnState::Connecting {
                has_connecting = true;
                continue;
            }
            if !(host.online && host.state == HostConnState::Online) {
                continue;
            }
            match lookup.probes.get(&host.id) {
                Some(HostSessionProbe::InFlight { .. }) => {
                    has_in_flight = true;
                }
                Some(HostSessionProbe::Settled { failed, .. }) => {
                    any_failed |= *failed;
                }
                None => match cached_background_sessions_cursor(pages, &host.id, host.generation) {
                    CachedSessionsPageState::Exhausted => {
                        lookup.probes.insert(
                            host.id.clone(),
                            HostSessionProbe::Settled {
                                generation: host.generation,
                                failed: false,
                            },
                        );
                    }
                    CachedSessionsPageState::ContinueFrom(cursor) => {
                        to_request.push(SessionProbeRequest {
                            host_id: host.id.clone(),
                            generation: host.generation,
                            cursor: Some(cursor),
                            pages_fetched: 1,
                        });
                    }
                    CachedSessionsPageState::FetchFromStart => {
                        to_request.push(SessionProbeRequest {
                            host_id: host.id.clone(),
                            generation: host.generation,
                            cursor: None,
                            pages_fetched: 0,
                        });
                    }
                },
            }
        }

        let outcome = if !to_request.is_empty() || has_in_flight || has_connecting {
            RemoteSessionLookupOutcome::Pending
        } else if any_failed {
            RemoteSessionLookupOutcome::Failed
        } else {
            RemoteSessionLookupOutcome::NotFound
        };
        (outcome, to_request)
    }

    fn record_probe_started(&mut self, req: &SessionProbeRequest, token: Option<u32>) {
        let Some(lookup) = self.session_lookup.as_mut() else {
            if let Some(t) = token {
                self.cancelled_lookup_tokens.insert(t);
            }
            return;
        };
        let next = match token {
            Some(t) => HostSessionProbe::InFlight {
                generation: req.generation,
                token: t,
                pages_fetched: req.pages_fetched,
            },
            None => HostSessionProbe::Settled {
                generation: req.generation,
                failed: true,
            },
        };
        lookup.probes.insert(req.host_id.clone(), next);
    }

    fn apply_session_lookup_reply(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        hosts: &[HostItem],
        self_device_id: Option<&str>,
    ) -> LookupReplyAction {
        if self.cancelled_lookup_tokens.remove(&token) {
            return LookupReplyAction::Consumed;
        }
        let cancelled = &mut self.cancelled_lookup_tokens;
        let Some(lookup) = self.session_lookup.as_mut() else {
            return LookupReplyAction::NotOwned;
        };
        let found = lookup.probes.iter().find_map(|(host_id, probe)| {
            if let HostSessionProbe::InFlight {
                generation,
                token: t,
                pages_fetched,
            } = *probe
                && t == token
            {
                Some((host_id.clone(), generation, pages_fetched))
            } else {
                None
            }
        });
        let Some((host_id, generation, pages_fetched)) = found else {
            return LookupReplyAction::NotOwned;
        };

        let still_valid = eligible_deep_link_remote_hosts(hosts, self_device_id)
            .into_iter()
            .any(|h| {
                h.id == host_id
                    && h.online
                    && h.state == HostConnState::Online
                    && h.generation == generation
            });
        if !still_valid {
            lookup.probes.remove(&host_id);
            return LookupReplyAction::Consumed;
        }

        match result {
            Ok(data) => match serde_json::from_value::<WorkspacePageReply>(data.clone()) {
                Ok(reply)
                    if reply.action == "workspacePage"
                        && reply.host_id == host_id
                        && reply.kind == WorkspaceKind::Sessions =>
                {
                    if reply.items.iter().any(|item| item.id == lookup.session_id) {
                        lookup.matched_host_id = Some(host_id);
                        for (_, probe) in lookup.probes.drain() {
                            if let HostSessionProbe::InFlight { token: other, .. } = probe
                                && other != token
                            {
                                cancelled.insert(other);
                            }
                        }
                        return LookupReplyAction::Consumed;
                    }
                    if let Some(next_cursor) = reply.next.filter(|c| !c.is_empty())
                        && pages_fetched + 1 < MAX_DEEP_LINK_LOOKUP_PAGES
                    {
                        return LookupReplyAction::Continue(SessionProbeRequest {
                            host_id,
                            generation,
                            cursor: Some(next_cursor),
                            pages_fetched: pages_fetched + 1,
                        });
                    }
                    lookup.probes.insert(
                        host_id,
                        HostSessionProbe::Settled {
                            generation,
                            failed: false,
                        },
                    );
                    LookupReplyAction::Consumed
                }
                _ => {
                    lookup.probes.insert(
                        host_id,
                        HostSessionProbe::Settled {
                            generation,
                            failed: true,
                        },
                    );
                    LookupReplyAction::Consumed
                }
            },
            Err(_) => {
                lookup.probes.insert(
                    host_id,
                    HostSessionProbe::Settled {
                        generation,
                        failed: true,
                    },
                );
                LookupReplyAction::Consumed
            }
        }
    }

    pub(crate) fn clear_search(&mut self) {
        self.pages
            .retain(|key, _| key.channel != PageChannel::Search);
        for pending in self.pending.values_mut() {
            if pending.key.channel == PageChannel::Search {
                pending.stale = true;
            }
        }
        self.expanded_overrides
            .retain(|key, _| key.channel != PageChannel::Search);
        self.active_search_queries.clear();
    }

    pub(super) fn is_host_expanded(
        &self,
        host_id: &str,
        kind: WorkspaceKind,
        channel: PageChannel,
        online: bool,
    ) -> bool {
        let key = HostViewKey::new(host_id, kind, channel);
        self.expanded_overrides.get(&key).copied().unwrap_or(online)
    }

    pub(super) fn toggle_host_expanded(
        &mut self,
        host_id: &str,
        kind: WorkspaceKind,
        channel: PageChannel,
        online: bool,
    ) {
        let key = HostViewKey::new(host_id, kind, channel);
        let current = self.expanded_overrides.get(&key).copied().unwrap_or(online);
        self.expanded_overrides.insert(key, !current);
    }

    pub(super) fn is_rows_expanded(&self, host_id: &str) -> bool {
        self.expanded_all_rows.contains(host_id)
    }

    pub(super) fn toggle_rows_expanded(&mut self, host_id: &str) {
        if !self.expanded_all_rows.remove(host_id) {
            self.expanded_all_rows.insert(host_id.to_owned());
        }
    }

    fn set_active_search_query(
        &mut self,
        host_id: &str,
        kind: WorkspaceKind,
        query: &str,
        include_archived: bool,
    ) {
        let include_archived = kind.supports_archived() && include_archived;
        let map_key = (host_id.to_owned(), kind);
        if self
            .active_search_queries
            .get(&map_key)
            .is_some_and(|(q, arch)| q == query && *arch == include_archived)
        {
            return;
        }
        self.active_search_queries
            .insert(map_key, (query.to_owned(), include_archived));
        self.pages.retain(|key, _| {
            !(key.channel == PageChannel::Search
                && key.host_id == host_id
                && key.kind == kind
                && (key.query != query || key.include_archived != include_archived))
        });
        for pending in self.pending.values_mut() {
            if pending.key.channel == PageChannel::Search
                && pending.key.host_id == host_id
                && pending.key.kind == kind
                && (pending.key.query != query || pending.key.include_archived != include_archived)
            {
                pending.stale = true;
            }
        }
    }

    pub(crate) fn invalidate_host(&mut self, host_id: &str, kind: Option<WorkspaceKind>) -> bool {
        let kind_matches = |entry_kind: WorkspaceKind| match kind {
            None => true,
            Some(WorkspaceKind::Sessions) => matches!(
                entry_kind,
                WorkspaceKind::Sessions | WorkspaceKind::Conversations | WorkspaceKind::Search
            ),
            Some(target) => entry_kind == target || entry_kind == WorkspaceKind::Search,
        };
        let mut changed = false;
        for (key, page) in &mut self.pages {
            if key.host_id == host_id && kind_matches(key.kind) {
                page.dirty = true;
                changed = true;
            }
        }
        // Any in-flight pagination cursor for an invalidated host/kind must not
        // append stale pages on top of newer data.
        for pending in self.pending.values_mut() {
            if pending.key.host_id == host_id
                && kind_matches(pending.key.kind)
                && pending.cursor.is_some()
            {
                pending.stale = true;
            }
        }
        if matches!(kind, None | Some(WorkspaceKind::Sessions))
            && let Some(lookup) = self.session_lookup.as_mut()
            && matches!(
                lookup.probes.get(host_id),
                Some(HostSessionProbe::Settled { .. })
            )
        {
            lookup.probes.remove(host_id);
        }
        changed
    }

    fn sync_scope(&mut self, filter: Option<&str>, remotes: &[ScopedRemoteHost]) {
        let filter_changed = self.last_filter.as_deref() != filter;
        if filter_changed {
            self.last_filter = filter.map(ToOwned::to_owned);
        }

        let in_scope: HashSet<&str> = remotes.iter().map(|h| h.id.as_str()).collect();
        let online_gens: HashMap<&str, Option<u64>> = remotes
            .iter()
            .filter(|h| h.online && h.state == HostConnState::Online)
            .map(|h| (h.id.as_str(), h.generation))
            .collect();

        self.pages.retain(|key, page| {
            let Some(&generation) = online_gens.get(key.host_id.as_str()) else {
                return false;
            };
            page.generation == generation
        });

        for pending in self.pending.values_mut() {
            let valid = online_gens
                .get(pending.key.host_id.as_str())
                .is_some_and(|&generation| generation == pending.generation);
            if !valid {
                pending.stale = true;
            }
        }

        self.expanded_overrides
            .retain(|key, _| in_scope.contains(key.host_id.as_str()));
        self.expanded_all_rows
            .retain(|id| in_scope.contains(id.as_str()));
        self.active_search_queries
            .retain(|(host_id, _), _| in_scope.contains(host_id.as_str()));
    }

    fn mark_pending_stale(&mut self, key: &PageKey) {
        for pending in self.pending.values_mut() {
            if &pending.key == key {
                pending.stale = true;
            }
        }
    }

    fn has_active_request(&self, key: &PageKey, cursor: Option<&str>) -> bool {
        self.pending
            .values()
            .any(|p| !p.stale && &p.key == key && p.cursor.as_deref() == cursor)
    }

    fn search_has_results_or_loading(
        &self,
        remotes: &[ScopedRemoteHost],
        kind: WorkspaceKind,
        query: &str,
        include_archived: bool,
    ) -> bool {
        let trimmed = query.trim();
        for host in remotes {
            if !host.online || host.state != HostConnState::Online {
                continue;
            }
            let key = PageKey::new_with_archived(
                host.id.clone(),
                kind,
                PageChannel::Search,
                trimmed,
                include_archived,
            );
            if let Some(page) = self.pages.get(&key)
                && page.generation == host.generation
                && (page.loading || page.total.unwrap_or(page.items.len()) > 0)
            {
                return true;
            }
        }
        false
    }

    fn search_scope_count(
        &self,
        remotes: &[ScopedRemoteHost],
        kind: WorkspaceKind,
        query: &str,
        include_archived: bool,
    ) -> usize {
        let trimmed = query.trim();
        let mut total = 0usize;
        for host in remotes {
            if !host.online || host.state != HostConnState::Online {
                continue;
            }
            let direct = PageKey::new_with_archived(
                host.id.clone(),
                kind,
                PageChannel::Search,
                trimmed,
                include_archived,
            );
            if let Some(page) = self.pages.get(&direct)
                && page.generation == host.generation
                && (page.loaded || !page.items.is_empty())
            {
                total = total.saturating_add(page.total.unwrap_or(page.items.len()));
                continue;
            }
            if !trimmed.is_empty()
                && !matches!(kind, WorkspaceKind::Search | WorkspaceKind::Conversations)
            {
                let aggregate = PageKey::new_with_archived(
                    host.id.clone(),
                    WorkspaceKind::Search,
                    PageChannel::Search,
                    trimmed,
                    include_archived,
                );
                if let Some(page) = self.pages.get(&aggregate)
                    && page.generation == host.generation
                    && page.loaded
                {
                    let target_kind = kind.as_str();
                    let hits = page
                        .items
                        .iter()
                        .filter(|item| item.resolved_target(WorkspaceKind::Search) == target_kind)
                        .count();
                    total = total.saturating_add(hits);
                }
            }
        }
        total
    }
}

pub(super) fn workspace_page_request(
    host_id: &str,
    kind: WorkspaceKind,
    query: &str,
    cursor: Option<&str>,
) -> Value {
    workspace_page_request_with_options(host_id, kind, query, cursor, false)
}

pub(super) fn workspace_page_request_with_options(
    host_id: &str,
    kind: WorkspaceKind,
    query: &str,
    cursor: Option<&str>,
    include_archived: bool,
) -> Value {
    let mut obj = Map::new();
    obj.insert("action".to_owned(), json!("workspacePage"));
    obj.insert("hostId".to_owned(), json!(host_id));
    obj.insert("kind".to_owned(), json!(kind.as_str()));
    if !query.is_empty() {
        obj.insert("query".to_owned(), json!(query));
    }
    if include_archived && kind.supports_archived() {
        obj.insert("includeArchived".to_owned(), json!(true));
    }
    if let Some(c) = cursor
        && !c.is_empty()
    {
        obj.insert("cursor".to_owned(), json!(c));
    }
    Value::Object(obj)
}

fn channel_for(kind: WorkspaceKind, trimmed_query: &str) -> PageChannel {
    if !trimmed_query.is_empty()
        || matches!(kind, WorkspaceKind::Search | WorkspaceKind::Conversations)
    {
        PageChannel::Search
    } else {
        PageChannel::Background
    }
}

fn eligible_deep_link_remote_hosts<'a>(
    hosts: &'a [HostItem],
    self_device_id: Option<&str>,
) -> Vec<&'a HostItem> {
    hosts
        .iter()
        .filter(|h| {
            self_device_id != Some(h.id.as_str())
                && !h.is_removed()
                && h.stop_reason != Some(StopReason::OtherAccount)
        })
        .collect()
}

fn cached_background_sessions_cursor(
    pages: &HashMap<PageKey, PageCache>,
    host_id: &str,
    generation: Option<u64>,
) -> CachedSessionsPageState {
    let key = PageKey::new(
        host_id,
        WorkspaceKind::Sessions,
        PageChannel::Background,
        "",
    );
    let Some(page) = pages.get(&key) else {
        return CachedSessionsPageState::FetchFromStart;
    };
    if !page.loaded || page.dirty || page.error.is_some() || page.generation != generation {
        return CachedSessionsPageState::FetchFromStart;
    }
    match page.next.as_ref().filter(|c| !c.is_empty()) {
        Some(cursor) => CachedSessionsPageState::ContinueFrom(cursor.clone()),
        None => CachedSessionsPageState::Exhausted,
    }
}

fn can_activate_target(
    remotes: &[ScopedRemoteHost],
    host_id: &str,
    expected_generation: Option<u64>,
) -> bool {
    remotes.iter().any(|host| {
        host.id == host_id
            && host.online
            && host.state == HostConnState::Online
            && host.generation == expected_generation
    })
}

fn flat_sidebar_scope(
    flat: bool,
    kind: WorkspaceKind,
    channel: PageChannel,
    local: bool,
    remotes: usize,
) -> bool {
    flat && kind == WorkspaceKind::Sessions
        && channel == PageChannel::Background
        && remotes + usize::from(local) > 1
}

fn flat_sidebar_order(remotes: &[ScopedRemoteHost]) -> Vec<usize> {
    let mut order: Vec<_> = (0..remotes.len()).collect();
    order.sort_by_cached_key(|&index| {
        let host = &remotes[index];
        (!host.online, host.name.to_lowercase())
    });
    order
}

fn resolve_scoped_remotes(
    paired: &[PairedHost],
    hosts: &[HostItem],
    filter: Option<&str>,
    workspaces: &[super::workspaces::HostWorkspace],
) -> Vec<ScopedRemoteHost> {
    if paired.iter().all(|h| h.is_self) {
        return Vec::new();
    }
    let ordered_all: Vec<Option<String>> = paired
        .iter()
        .map(|h| (!h.is_self).then(|| h.id.clone()))
        .collect();
    let online_remote_ids: HashSet<String> = paired
        .iter()
        .filter(|h| !h.is_self && !h.offline && !h.connecting)
        .map(|h| h.id.clone())
        .collect();
    let shown = resolve_shown_host_ids(&ordered_all, &online_remote_ids, filter, workspaces);
    let by_id: HashMap<&str, &HostItem> = hosts.iter().map(|h| (h.id.as_str(), h)).collect();
    let mut out = Vec::new();
    for entry in shown {
        let Some(host_id) = entry else {
            continue;
        };
        if let Some(host) = by_id.get(host_id.as_str())
            && host.stop_reason != Some(StopReason::OtherAccount)
        {
            out.push(ScopedRemoteHost {
                id: host.id.clone(),
                name: host.name.clone(),
                platform: host.platform.clone(),
                online: host.online,
                state: host.state,
                via: host.via.clone(),
                stop_reason: host.stop_reason,
                relay_problem: host.relay_problem,
                last_online_at: host.last_online_at,
                generation: host.generation,
            });
        }
    }
    out
}

pub(super) enum TargetAction {
    Workspace { kind: String, id: String },
    ArchivedSession { session_id: String },
    PluginSearchResult(crate::host::remote::RemotePluginSearchTarget),
}

pub(super) struct TargetActivation {
    pub(super) host_id: String,
    pub(super) generation: Option<u64>,
    pub(super) action: TargetAction,
    pub(super) close_find: bool,
}

impl Workbench {
    /// Clears all cached multi-host workspace index pages and pending requests.
    /// Call on window close, local service disconnect, or leaving multi-host mode.
    pub(crate) fn clear_workspace_index(&mut self) {
        self.live_hosts.index.clear();
    }

    /// Clears only Global Search remote index state, leaving sidebar/page caches intact.
    pub(crate) fn clear_workspace_search(&mut self) {
        self.live_hosts.index.clear_search();
    }

    /// Cancels any active remote-session lookup for a host-unspecified `kettu://session/<id>`.
    pub(crate) fn clear_remote_session_lookup(&mut self) {
        self.live_hosts.index.clear_session_lookup();
    }

    /// Probes all eligible paired remote hosts (including those whose windows are not open or
    /// currently hidden by the sidebar workspace filter) for `session_id` via `workspacePage`.
    pub(crate) fn probe_remote_session_deep_link(
        &mut self,
        session_id: &str,
        cx: &mut Context<Self>,
    ) -> RemoteSessionLookupOutcome {
        if self.is_remote_workspace() || !self.services_ready() {
            self.live_hosts.index.clear_session_lookup();
            return RemoteSessionLookupOutcome::NotFound;
        }
        let Some((hosts, self_device_id, key_failed)) =
            self.live_hosts.snapshot.as_ref().map(|s| {
                (
                    s.hosts.clone(),
                    s.self_device_id.clone(),
                    s.identity.key_failed,
                )
            })
        else {
            return if self.live_hosts.failed {
                self.live_hosts.index.clear_session_lookup();
                RemoteSessionLookupOutcome::Failed
            } else {
                RemoteSessionLookupOutcome::Pending
            };
        };
        let (outcome, to_request) = self.live_hosts.index.plan_session_lookup(
            session_id,
            &hosts,
            self_device_id.as_deref(),
            key_failed,
        );
        if to_request.is_empty() {
            return outcome;
        }
        let mut any_sent = false;
        for req in &to_request {
            let payload = workspace_page_request(
                &req.host_id,
                WorkspaceKind::Sessions,
                "",
                req.cursor.as_deref(),
            );
            let token = self.send_service("hosts", 0, payload, cx);
            if token.is_some() {
                any_sent = true;
            }
            self.live_hosts.index.record_probe_started(req, token);
        }
        if any_sent {
            RemoteSessionLookupOutcome::Pending
        } else {
            let (recheck, _) = self.live_hosts.index.plan_session_lookup(
                session_id,
                &hosts,
                self_device_id.as_deref(),
                key_failed,
            );
            recheck
        }
    }

    /// Synchronizes index cache against current paired remote hosts and active workspace
    /// filter, dropping disconnected, removed, or out-of-scope hosts immediately.
    pub(crate) fn sync_workspace_index_hosts(&mut self) {
        if self.is_remote_workspace() || self.live.is_none() {
            self.clear_workspace_index();
            return;
        }
        let remotes = self.scoped_index_remotes();
        let filter = self.live_hosts.workspaces.active_filter.clone();
        self.live_hosts
            .index
            .sync_scope(filter.as_deref(), &remotes);
    }

    fn scoped_index_remotes(&self) -> Vec<ScopedRemoteHost> {
        let paired = self.paired_workspace_hosts();
        let hosts = self
            .live_hosts
            .snapshot
            .as_ref()
            .map_or(&[][..], |snap| snap.hosts.as_slice());
        resolve_scoped_remotes(
            &paired,
            hosts,
            self.live_hosts.workspaces.active_filter.as_deref(),
            self.live_hosts.workspaces.workspaces(),
        )
    }

    pub(super) fn activate_workspace_index_target(
        &mut self,
        target: TargetActivation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_remote_workspace() || !self.services_ready() {
            return;
        }
        let remotes = self.scoped_index_remotes();
        if !can_activate_target(&remotes, &target.host_id, target.generation) {
            self.sync_workspace_index_hosts();
            cx.notify();
            return;
        }
        if target.close_find || matches!(self.overlay, Some(Overlay::Find(_))) {
            self.clear_workspace_search();
            if matches!(self.overlay, Some(Overlay::Find(_))) {
                self.dismiss(window, cx);
            }
        }
        match target.action {
            TargetAction::Workspace { kind, id } => {
                self.open_workspace_target(target.host_id, kind, id, window, cx);
            }
            TargetAction::ArchivedSession { session_id } => {
                self.open_remote_archived_session(target.host_id, session_id, window, cx);
            }
            TargetAction::PluginSearchResult(plugin_target) => {
                self.open_remote_plugin_search_result(target.host_id, plugin_target, window, cx);
            }
        }
    }

    pub(super) fn request_workspace_page(
        &mut self,
        key: PageKey,
        cursor: Option<&str>,
        generation: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if !self.services_ready() || self.is_remote_workspace() {
            return;
        }
        if self.live_hosts.index.has_active_request(&key, cursor) {
            return;
        }
        if cursor.is_none() {
            self.live_hosts.index.mark_pending_stale(&key);
        }
        let payload = workspace_page_request_with_options(
            &key.host_id,
            key.kind,
            &key.query,
            cursor,
            key.include_archived,
        );
        let page = self.live_hosts.index.pages.entry(key.clone()).or_default();
        page.generation = generation;
        if cursor.is_some() {
            page.loading_more = true;
        } else {
            page.loading = true;
        }
        page.error = None;

        if let Some(token) = self.send_service("hosts", 0, payload, cx) {
            self.live_hosts.index.pending.insert(
                token,
                PendingPage {
                    key,
                    cursor: cursor.map(ToOwned::to_owned),
                    generation,
                    stale: false,
                },
            );
        } else {
            let page = self.live_hosts.index.pages.entry(key).or_default();
            page.loading = false;
            page.loading_more = false;
            page.dirty = false;
            page.error = Some("request_failed".to_owned());
        }
    }

    pub(super) fn refresh_workspace_host(
        &mut self,
        host_id: &str,
        kind: WorkspaceKind,
        channel: PageChannel,
        query: &str,
        include_archived: bool,
        cx: &mut Context<Self>,
    ) {
        let remotes = self.scoped_index_remotes();
        let Some(host) = remotes
            .iter()
            .find(|h| h.id == host_id && h.online && h.state == HostConnState::Online)
        else {
            return;
        };
        let generation = host.generation;
        let trimmed = query.trim();
        if channel == PageChannel::Search {
            self.live_hosts
                .index
                .set_active_search_query(host_id, kind, trimmed, include_archived);
        }
        let key = PageKey::new_with_archived(host_id, kind, channel, trimmed, include_archived);
        self.request_workspace_page(key, None, generation, cx);
        cx.notify();
    }

    pub(super) fn load_more_workspace_host(
        &mut self,
        host_id: &str,
        kind: WorkspaceKind,
        channel: PageChannel,
        query: &str,
        include_archived: bool,
        cx: &mut Context<Self>,
    ) {
        let remotes = self.scoped_index_remotes();
        let Some(host) = remotes
            .iter()
            .find(|h| h.id == host_id && h.online && h.state == HostConnState::Online)
        else {
            return;
        };
        let generation = host.generation;
        let key =
            PageKey::new_with_archived(host_id, kind, channel, query.trim(), include_archived);
        let Some(next) = self
            .live_hosts
            .index
            .pages
            .get(&key)
            .filter(|p| !p.loading && !p.loading_more && p.generation == generation)
            .and_then(|p| p.next.clone())
        else {
            return;
        };
        self.request_workspace_page(key, Some(&next), generation, cx);
        cx.notify();
    }

    /// Consumes `'hosts'` service replies and `workspaceChanged` pushes belonging
    /// to the multi-host workspace index. Returns `true` when consumed.
    pub(crate) fn receive_workspace_index(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if token == 0 {
            let Ok(value) = result else {
                return false;
            };
            if value.get("event").and_then(Value::as_str) != Some("workspaceChanged") {
                return false;
            }
            let Some(host_id) = value.get("hostId").and_then(Value::as_str) else {
                return true;
            };
            let kind = value
                .get("kind")
                .and_then(Value::as_str)
                .and_then(WorkspaceKind::parse);
            if self.live_hosts.index.invalidate_host(host_id, kind) {
                cx.notify();
            }
            return true;
        }

        let (hosts, self_device_id) = self
            .live_hosts
            .snapshot
            .as_ref()
            .map(|s| (s.hosts.clone(), s.self_device_id.clone()))
            .unwrap_or_default();
        match self.live_hosts.index.apply_session_lookup_reply(
            token,
            result,
            &hosts,
            self_device_id.as_deref(),
        ) {
            LookupReplyAction::NotOwned => {}
            LookupReplyAction::Consumed => {
                cx.notify();
                return true;
            }
            LookupReplyAction::Continue(next_req) => {
                let payload = workspace_page_request(
                    &next_req.host_id,
                    WorkspaceKind::Sessions,
                    "",
                    next_req.cursor.as_deref(),
                );
                let next_token = self.send_service("hosts", 0, payload, cx);
                self.live_hosts
                    .index
                    .record_probe_started(&next_req, next_token);
                cx.notify();
                return true;
            }
        }

        let Some(pending) = self.live_hosts.index.pending.remove(&token) else {
            return false;
        };
        if self.is_remote_workspace() || self.live.is_none() {
            self.clear_workspace_index();
            return true;
        }
        let remotes = self.scoped_index_remotes();
        let filter = self.live_hosts.workspaces.active_filter.clone();
        self.live_hosts
            .index
            .sync_scope(filter.as_deref(), &remotes);

        if pending.stale || !can_activate_target(&remotes, &pending.key.host_id, pending.generation)
        {
            return true;
        }
        if pending.key.channel == PageChannel::Search {
            let matches_active = self
                .live_hosts
                .index
                .active_search_queries
                .get(&(pending.key.host_id.clone(), pending.key.kind))
                .is_some_and(|(q, arch)| {
                    q == &pending.key.query && *arch == pending.key.include_archived
                });
            if !matches_active {
                return true;
            }
        }

        let key = pending.key;
        match result {
            Ok(data) => match serde_json::from_value::<WorkspacePageReply>(data.clone()) {
                Ok(reply)
                    if reply.action == "workspacePage"
                        && reply.host_id == key.host_id
                        && reply.kind == key.kind =>
                {
                    let page = self.live_hosts.index.pages.entry(key).or_default();
                    page.generation = pending.generation;
                    page.apply_page(reply, pending.cursor.is_some());
                }
                _ => {
                    let page = self.live_hosts.index.pages.entry(key).or_default();
                    page.loading = false;
                    page.loading_more = false;
                    page.dirty = false;
                    page.error = Some("request_failed".to_owned());
                }
            },
            Err(code) => {
                let page = self.live_hosts.index.pages.entry(key).or_default();
                page.loading = false;
                page.loading_more = false;
                page.dirty = false;
                page.error = Some(code.clone());
            }
        }
        cx.notify();
        true
    }

    fn prepare_for_channel(
        &mut self,
        kind: &str,
        query: &str,
        channel: PageChannel,
        include_archived: bool,
        cx: &mut Context<Self>,
    ) -> Option<()> {
        let kind = WorkspaceKind::parse(kind)?;
        let query = query.trim();
        let include_archived =
            channel == PageChannel::Search && kind.supports_archived() && include_archived;
        if matches!(kind, WorkspaceKind::Search | WorkspaceKind::Conversations) && query.is_empty()
        {
            return None;
        }
        if self.is_remote_workspace() || self.live.is_none() {
            self.clear_workspace_index();
            return None;
        }
        let remotes = self.scoped_index_remotes();
        let filter = self.live_hosts.workspaces.active_filter.clone();
        self.live_hosts
            .index
            .sync_scope(filter.as_deref(), &remotes);
        if remotes.is_empty() {
            return None;
        }

        if self.services_ready() {
            let flat = flat_sidebar_scope(
                self.settings.flat_sidebar,
                kind,
                channel,
                self.workspace_includes_local(),
                remotes.len(),
            );
            for host in &remotes {
                if !host.online || host.state != HostConnState::Online {
                    continue;
                }
                if channel == PageChannel::Search {
                    self.live_hosts.index.set_active_search_query(
                        &host.id,
                        kind,
                        query,
                        include_archived,
                    );
                }
                // A collapsed computer in the grouped view must still supply its flat rows.
                if !flat
                    && !self
                        .live_hosts
                        .index
                        .is_host_expanded(&host.id, kind, channel, host.online)
                {
                    continue;
                }
                let key = PageKey::new_with_archived(
                    host.id.clone(),
                    kind,
                    channel,
                    query,
                    include_archived,
                );
                let needs_fetch = match self.live_hosts.index.pages.get(&key) {
                    None => true,
                    Some(page) => {
                        page.generation != host.generation
                            || (!page.loaded && !page.loading && page.error.is_none())
                            || (page.dirty && !page.loading)
                    }
                };
                if needs_fetch {
                    let gen_changed = self
                        .live_hosts
                        .index
                        .pages
                        .get(&key)
                        .is_some_and(|p| p.generation != host.generation);
                    if gen_changed && let Some(page) = self.live_hosts.index.pages.get_mut(&key) {
                        page.items.clear();
                        page.next = None;
                        page.total = None;
                        page.loaded = false;
                        page.dirty = false;
                    }
                    self.request_workspace_page(key, None, host.generation, cx);
                }
            }
        }

        Some(())
    }

    fn render_for_channel(
        &self,
        kind: &str,
        query: &str,
        channel: PageChannel,
        include_archived: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.live.is_none() || self.is_remote_workspace() {
            return None;
        }
        let kind = WorkspaceKind::parse(kind)?;
        let query = query.trim();
        let include_archived =
            channel == PageChannel::Search && kind.supports_archived() && include_archived;
        if matches!(kind, WorkspaceKind::Search | WorkspaceKind::Conversations) && query.is_empty()
        {
            return None;
        }
        let remotes = self.scoped_index_remotes();
        (!remotes.is_empty()).then(|| {
            self.render_workspace_index_view(kind, channel, query, include_archived, &remotes, cx)
        })
    }

    /// Prepares remote host resource groups for sidebar/page background lists.
    /// Automatically isolates non-empty queries or `search`/`conversations` into `PageChannel::Search`.
    pub(crate) fn prepare_workspace_index(
        &mut self,
        kind: &str,
        query: &str,
        cx: &mut Context<Self>,
    ) -> Option<()> {
        let parsed = WorkspaceKind::parse(kind)?;
        let channel = channel_for(parsed, query.trim());
        self.prepare_for_channel(kind, query, channel, false, cx)
    }

    /// Renders remote host resource groups for sidebar/page background lists.
    pub(crate) fn render_workspace_index(
        &self,
        kind: &str,
        query: &str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let parsed = WorkspaceKind::parse(kind)?;
        let channel = channel_for(parsed, query.trim());
        self.render_for_channel(kind, query, channel, false, cx)
    }

    /// Prepares remote host results strictly in the isolated Global Search channel.
    pub(crate) fn prepare_workspace_search(
        &mut self,
        kind: &str,
        query: &str,
        include_archived: bool,
        cx: &mut Context<Self>,
    ) -> Option<()> {
        self.prepare_for_channel(kind, query, PageChannel::Search, include_archived, cx)
    }

    /// Renders remote host results strictly in the isolated Global Search channel
    /// (keyboard Enter/Space activation + automatic `Overlay::Find` dismissal on navigation).
    pub(crate) fn render_workspace_search(
        &self,
        kind: &str,
        query: &str,
        include_archived: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.render_for_channel(kind, query, PageChannel::Search, include_archived, cx)
    }

    /// Returns true if any in-scope online remote host currently has matching items or an
    /// in-flight search request for `(kind, query, include_archived)`.
    pub(crate) fn workspace_search_has_results_or_loading(
        &self,
        kind: &str,
        query: &str,
        include_archived: bool,
    ) -> bool {
        if self.live.is_none() || self.is_remote_workspace() {
            return false;
        }
        let Some(kind) = WorkspaceKind::parse(kind) else {
            return false;
        };
        let remotes = self.scoped_index_remotes();
        self.live_hosts
            .index
            .search_has_results_or_loading(&remotes, kind, query, include_archived)
    }

    /// Returns the cached remote item count for a Global Search scope `(kind, query, include_archived)`
    /// across in-scope online remote hosts (falling back to loaded aggregate `"search"` target counts
    /// before a single-scope page is opened).
    pub(crate) fn workspace_search_scope_count(
        &self,
        kind: &str,
        query: &str,
        include_archived: bool,
    ) -> usize {
        if self.live.is_none() || self.is_remote_workspace() {
            return 0;
        }
        let Some(kind) = WorkspaceKind::parse(kind) else {
            return 0;
        };
        let remotes = self.scoped_index_remotes();
        self.live_hosts
            .index
            .search_scope_count(&remotes, kind, query, include_archived)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hosts_live::workspaces::{
        HostWorkspace, ONLINE_HOSTS_FILTER, THIS_COMPUTER_HOST_ID, build_paired_hosts,
    };

    fn sample_host(id: &str, name: &str, state: HostConnState, generation: u64) -> HostItem {
        let state_str = match state {
            HostConnState::Online => "online",
            HostConnState::Connecting => "connecting",
            HostConnState::Offline => "offline",
            HostConnState::Stopped => "stopped",
        };
        serde_json::from_value(json!({
            "id": id,
            "name": name,
            "platform": "linux",
            "online": state == HostConnState::Online,
            "state": state_str,
            "version": "0.9.5",
            "generation": generation,
        }))
        .unwrap()
    }

    #[test]
    fn builds_strict_workspace_page_request_without_extra_fields() {
        assert_eq!(
            workspace_page_request("h1", WorkspaceKind::Sessions, "", None),
            json!({
                "action": "workspacePage",
                "hostId": "h1",
                "kind": "sessions",
            })
        );
        assert_eq!(
            workspace_page_request("h1", WorkspaceKind::Workflows, "release", Some("g2:60")),
            json!({
                "action": "workspacePage",
                "hostId": "h1",
                "kind": "workflows",
                "query": "release",
                "cursor": "g2:60",
            })
        );
        assert_eq!(
            workspace_page_request("h1", WorkspaceKind::Conversations, "auth", None),
            json!({
                "action": "workspacePage",
                "hostId": "h1",
                "kind": "conversations",
                "query": "auth",
            })
        );
    }

    #[test]
    fn search_channel_is_isolated_from_background_list_cache() {
        let mut state = State::default();
        let bg_key = PageKey::new("h1", WorkspaceKind::Sessions, PageChannel::Background, "");
        let search_empty_key = PageKey::new("h1", WorkspaceKind::Sessions, PageChannel::Search, "");
        let search_query_key =
            PageKey::new("h1", WorkspaceKind::Sessions, PageChannel::Search, "deploy");

        state.pages.insert(
            bg_key.clone(),
            PageCache {
                generation: Some(1),
                loaded: true,
                items: vec![WorkspaceItem {
                    id: "sess-bg".to_owned(),
                    title: "Background session".to_owned(),
                    target: Some("sessions".to_owned()),
                    ..Default::default()
                }],
                ..Default::default()
            },
        );

        state.set_active_search_query("h1", WorkspaceKind::Sessions, "", false);
        state.pages.insert(
            search_empty_key.clone(),
            PageCache {
                generation: Some(1),
                loaded: true,
                ..Default::default()
            },
        );
        // Switching query inside Search prunes older Search query cache ONLY,
        // never touching Background sidebar cache.
        state.set_active_search_query("h1", WorkspaceKind::Sessions, "deploy", false);
        state.pages.insert(
            search_query_key.clone(),
            PageCache {
                generation: Some(1),
                loaded: true,
                ..Default::default()
            },
        );

        assert!(state.pages.contains_key(&bg_key));
        assert_eq!(state.pages[&bg_key].items[0].id, "sess-bg");
        assert!(!state.pages.contains_key(&search_empty_key));
        assert!(state.pages.contains_key(&search_query_key));

        // Clearing search leaves Background cache and fold state intact.
        state.toggle_host_expanded("h1", WorkspaceKind::Sessions, PageChannel::Background, true);
        state.toggle_host_expanded("h1", WorkspaceKind::Sessions, PageChannel::Search, true);
        state.clear_search();
        assert!(state.pages.contains_key(&bg_key));
        assert!(!state.pages.contains_key(&search_query_key));
        assert!(!state.is_host_expanded(
            "h1",
            WorkspaceKind::Sessions,
            PageChannel::Background,
            true
        ));
        assert!(state.is_host_expanded("h1", WorkspaceKind::Sessions, PageChannel::Search, true));
    }

    #[test]
    fn resolves_all_resource_targets_and_preserves_paginated_items() {
        let long_title = "Very long session title ".repeat(20);
        let mut cache = PageCache::default();
        let page1: WorkspacePageReply = serde_json::from_value(json!({
            "action": "workspacePage",
            "hostId": "h1",
            "kind": "sessions",
            "items": (0..60).map(|i| json!({
                "id": format!("sess-{i}"),
                "title": if i == 0 { long_title.clone() } else { format!("Session {i}") },
                "unread": i == 0,
            })).collect::<Vec<_>>(),
            "next": "g1:60",
            "total": 90,
        }))
        .unwrap();
        cache.apply_page(page1, false);
        assert_eq!(cache.items.len(), 60);
        assert_eq!(cache.items[0].title, long_title);
        assert_eq!(cache.next.as_deref(), Some("g1:60"));
        assert_eq!(cache.total, Some(90));

        let page2: WorkspacePageReply = serde_json::from_value(json!({
            "action": "workspacePage",
            "hostId": "h1",
            "kind": "sessions",
            "items": [
                { "id": "sess-59", "title": "Duplicate" },
                { "id": "sess-60", "title": "Session 60" },
                { "id": "sess-61", "title": "Session 61" },
            ],
            "next": null,
            "total": 62,
        }))
        .unwrap();
        cache.apply_page(page2, true);
        assert_eq!(cache.items.len(), 62);
        assert_eq!(cache.items[59].title, "Session 59");
        assert_eq!(cache.items[60].id, "sess-60");
        assert_eq!(cache.next, None);

        assert_eq!(WorkspaceKind::Workflows.open_host_kind(), "workflows");
        assert_eq!(WorkspaceKind::Projects.open_host_kind(), "projects");
        assert_eq!(WorkspaceKind::Conversations.open_host_kind(), "sessions");
        assert_eq!(WorkspaceKind::Search.open_host_kind(), "sessions");

        let workflow_hit = WorkspaceItem {
            id: "wf-release".to_owned(),
            title: "Release".to_owned(),
            target: Some("workflows".to_owned()),
            ..Default::default()
        };
        assert_eq!(
            workflow_hit.resolved_target(WorkspaceKind::Search),
            "workflows"
        );
        let project_hit = WorkspaceItem {
            target: Some("projects".to_owned()),
            ..workflow_hit.clone()
        };
        assert_eq!(
            project_hit.resolved_target(WorkspaceKind::Search),
            "projects"
        );
        assert_eq!(
            WorkspaceItem {
                target: None,
                ..workflow_hit
            }
            .resolved_target(WorkspaceKind::Conversations),
            "sessions"
        );
    }

    #[test]
    fn scope_sync_and_activation_guard_reject_switched_or_disconnected_hosts() {
        let mut state = State::default();
        let k1 = PageKey::new("h1", WorkspaceKind::Sessions, PageChannel::Background, "");
        let k2 = PageKey::new("h2", WorkspaceKind::Tasks, PageChannel::Search, "auth");
        state.pages.insert(
            k1.clone(),
            PageCache {
                generation: Some(1),
                loaded: true,
                ..Default::default()
            },
        );
        state.pages.insert(
            k2.clone(),
            PageCache {
                generation: Some(2),
                loaded: true,
                ..Default::default()
            },
        );
        state.pending.insert(
            7,
            PendingPage {
                key: k2.clone(),
                cursor: None,
                generation: Some(2),
                stale: false,
            },
        );

        let hosts = vec![
            sample_host("h1", "Box A", HostConnState::Online, 1),
            sample_host("h2", "Box B", HostConnState::Offline, 2),
        ];
        let paired = build_paired_hosts("Local".to_owned(), "win32", &hosts);
        let remotes = resolve_scoped_remotes(&paired, &hosts, None, &[]);
        state.sync_scope(None, &remotes);

        assert!(state.pages.contains_key(&k1));
        assert!(!state.pages.contains_key(&k2));
        assert!(state.pending.get(&7).unwrap().stale);
        assert!(can_activate_target(&remotes, "h1", Some(1)));
        assert!(!can_activate_target(&remotes, "h1", Some(2)));
        assert!(!can_activate_target(&remotes, "h2", Some(2)));

        // Switching active filter to a different host prevents opening h1's stale target.
        let narrowed = resolve_scoped_remotes(&paired, &hosts, Some(THIS_COMPUTER_HOST_ID), &[]);
        assert!(!can_activate_target(&narrowed, "h1", Some(1)));

        // Generation bump on reconnect evicts cached pages for fresh reload.
        let hosts_reconnected = vec![sample_host("h1", "Box A", HostConnState::Online, 2)];
        let paired2 = build_paired_hosts("Local".to_owned(), "win32", &hosts_reconnected);
        let remotes2 = resolve_scoped_remotes(&paired2, &hosts_reconnected, None, &[]);
        state.sync_scope(None, &remotes2);
        assert!(!state.pages.contains_key(&k1));
    }

    #[test]
    fn invalidation_marks_sessions_conversations_and_search_across_both_channels() {
        let mut state = State::default();
        let sessions_bg = PageKey::new("h1", WorkspaceKind::Sessions, PageChannel::Background, "");
        let sessions_search =
            PageKey::new("h1", WorkspaceKind::Sessions, PageChannel::Search, "deploy");
        let conv_search = PageKey::new(
            "h1",
            WorkspaceKind::Conversations,
            PageChannel::Search,
            "deploy",
        );
        let tasks_bg = PageKey::new("h1", WorkspaceKind::Tasks, PageChannel::Background, "");
        let search_all = PageKey::new("h1", WorkspaceKind::Search, PageChannel::Search, "deploy");
        for key in [
            &sessions_bg,
            &sessions_search,
            &conv_search,
            &tasks_bg,
            &search_all,
        ] {
            state.pages.insert(
                key.clone(),
                PageCache {
                    loaded: true,
                    ..Default::default()
                },
            );
        }
        state.pending.insert(
            11,
            PendingPage {
                key: sessions_search.clone(),
                cursor: Some("g1:60".to_owned()),
                generation: Some(1),
                stale: false,
            },
        );

        assert!(state.invalidate_host("h1", Some(WorkspaceKind::Sessions)));
        assert!(state.pages[&sessions_bg].dirty);
        assert!(state.pages[&sessions_search].dirty);
        assert!(state.pages[&conv_search].dirty);
        assert!(state.pages[&search_all].dirty);
        assert!(!state.pages[&tasks_bg].dirty);
        assert!(state.pending[&11].stale);

        assert!(state.invalidate_host("h1", None));
        assert!(state.pages[&tasks_bg].dirty);
    }

    #[test]
    fn flat_sidebar_only_replaces_multi_computer_session_groups() {
        let sessions = WorkspaceKind::Sessions;
        let background = PageChannel::Background;
        assert!(flat_sidebar_scope(true, sessions, background, true, 1));
        assert!(flat_sidebar_scope(true, sessions, background, false, 2));
        assert!(!flat_sidebar_scope(true, sessions, background, false, 1));
        assert!(!flat_sidebar_scope(true, sessions, background, true, 0));
        assert!(!flat_sidebar_scope(false, sessions, background, true, 2));
        assert!(!flat_sidebar_scope(
            true,
            sessions,
            PageChannel::Search,
            true,
            1
        ));
        assert!(!flat_sidebar_scope(
            true,
            WorkspaceKind::Tasks,
            background,
            true,
            1
        ));
    }

    #[test]
    fn flat_sidebar_sorts_online_computers_without_changing_navigation_identity() {
        let hosts = vec![
            sample_host("one", "Beta", HostConnState::Online, 3),
            sample_host("two", "Abel", HostConnState::Offline, 5),
            sample_host("three", "alpha", HostConnState::Online, 7),
        ];
        let paired = build_paired_hosts("Local".to_owned(), "win32", &hosts);
        let remotes = resolve_scoped_remotes(&paired, &hosts, None, &[]);
        let sorted = flat_sidebar_order(&remotes)
            .into_iter()
            .map(|index| remotes[index].id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(sorted, ["three", "one", "two"]);
        assert!(can_activate_target(&remotes, sorted[0], Some(7)));
        assert!(!can_activate_target(&remotes, sorted[0], Some(3)));
        assert!(!can_activate_target(&remotes, sorted[2], Some(5)));
    }

    #[test]
    fn scoped_remotes_filters_by_active_filter_and_omits_local() {
        let hosts = vec![
            sample_host("corp-1", "Corp 1", HostConnState::Online, 1),
            sample_host("home-1", "Home 1", HostConnState::Offline, 1),
        ];
        let paired = build_paired_hosts("Local".to_owned(), "win32", &hosts);
        let ws = vec![HostWorkspace {
            id: "company".to_owned(),
            name: "Company".to_owned(),
            host_ids: vec![THIS_COMPUTER_HOST_ID.to_owned(), "corp-1".to_owned()],
        }];

        assert_eq!(
            resolve_scoped_remotes(&paired, &hosts, None, &ws)
                .into_iter()
                .map(|h| h.id)
                .collect::<Vec<_>>(),
            vec!["corp-1", "home-1"]
        );
        assert!(
            resolve_scoped_remotes(&paired, &hosts, Some(THIS_COMPUTER_HOST_ID), &ws).is_empty()
        );
        assert_eq!(
            resolve_scoped_remotes(&paired, &hosts, Some(ONLINE_HOSTS_FILTER), &ws)
                .into_iter()
                .map(|h| h.id)
                .collect::<Vec<_>>(),
            vec!["corp-1"]
        );
        assert_eq!(
            resolve_scoped_remotes(&paired, &hosts, Some("ws:company"), &ws)
                .into_iter()
                .map(|h| h.id)
                .collect::<Vec<_>>(),
            vec!["corp-1"]
        );
    }

    #[test]
    fn search_summary_and_scope_counts_track_direct_and_aggregate_pages() {
        let hosts = vec![
            sample_host("corp-1", "Corp 1", HostConnState::Online, 2),
            sample_host("home-1", "Home 1", HostConnState::Offline, 1),
        ];
        let paired = build_paired_hosts("Local".to_owned(), "win32", &hosts);
        let remotes = resolve_scoped_remotes(&paired, &hosts, None, &[]);
        let mut state = State::default();

        // Loaded aggregate "search" page populates per-kind tab counts before opening each tab.
        let agg_key = PageKey::new(
            "corp-1",
            WorkspaceKind::Search,
            PageChannel::Search,
            "deploy",
        );
        state.pages.insert(
            agg_key,
            PageCache {
                items: vec![
                    WorkspaceItem {
                        id: "wf-1".into(),
                        title: "Deploy Flow".into(),
                        target: Some("workflows".into()),
                        ..Default::default()
                    },
                    WorkspaceItem {
                        id: "/srv/deploy".into(),
                        title: "deploy".into(),
                        description: Some("/srv".into()),
                        target: Some("projects".into()),
                        ..Default::default()
                    },
                ],
                next: None,
                total: Some(2),
                generation: Some(2),
                loaded: true,
                loading: false,
                loading_more: false,
                dirty: false,
                error: None,
            },
        );
        assert!(state.search_has_results_or_loading(
            &remotes,
            WorkspaceKind::Search,
            "deploy",
            false
        ));
        assert_eq!(
            state.search_scope_count(&remotes, WorkspaceKind::Workflows, "deploy", false),
            1
        );
        assert_eq!(
            state.search_scope_count(&remotes, WorkspaceKind::Projects, "deploy", false),
            1
        );
        assert_eq!(
            state.search_scope_count(&remotes, WorkspaceKind::Tasks, "deploy", false),
            0
        );

        // Once a direct single-kind page is loaded, its authoritative total overrides aggregate hits.
        let direct_wf = PageKey::new(
            "corp-1",
            WorkspaceKind::Workflows,
            PageChannel::Search,
            "deploy",
        );
        state.pages.insert(
            direct_wf,
            PageCache {
                items: vec![],
                next: Some("g2:60".into()),
                total: Some(7),
                generation: Some(2),
                loaded: true,
                loading: false,
                loading_more: false,
                dirty: false,
                error: None,
            },
        );
        assert_eq!(
            state.search_scope_count(&remotes, WorkspaceKind::Workflows, "deploy", false),
            7
        );
        assert!(state.search_has_results_or_loading(
            &remotes,
            WorkspaceKind::Workflows,
            "deploy",
            false
        ));

        // Stale generation or empty completed page is not treated as active results.
        let empty_tasks = PageKey::new(
            "corp-1",
            WorkspaceKind::Tasks,
            PageChannel::Search,
            "deploy",
        );
        state.pages.insert(
            empty_tasks,
            PageCache {
                generation: Some(2),
                loaded: true,
                ..Default::default()
            },
        );
        assert!(!state.search_has_results_or_loading(
            &remotes,
            WorkspaceKind::Tasks,
            "deploy",
            false
        ));
    }

    #[test]
    fn deep_link_session_lookup_hits_cache_and_skips_exhausted_hosts() {
        let hosts = vec![
            sample_host("corp-1", "Corp 1", HostConnState::Online, 2),
            sample_host("home-1", "Home 1", HostConnState::Online, 5),
        ];
        let mut state = State::default();
        let bg_corp = PageKey::new(
            "corp-1",
            WorkspaceKind::Sessions,
            PageChannel::Background,
            "",
        );
        state.pages.insert(
            bg_corp,
            PageCache {
                items: vec![WorkspaceItem {
                    id: "sess-remote-1".into(),
                    title: "Fix deploy".into(),
                    project: Some("Kettu".into()),
                    updated_at: Some(100),
                    target: Some("sessions".into()),
                    ..Default::default()
                }],
                next: None,
                total: Some(1),
                generation: Some(2),
                loaded: true,
                ..Default::default()
            },
        );

        // Immediate cache hit returns Found with zero RPCs.
        let (outcome, reqs) = state.plan_session_lookup("sess-remote-1", &hosts, None, false);
        assert_eq!(outcome, RemoteSessionLookupOutcome::Found("corp-1".into()));
        assert!(reqs.is_empty());

        // For an unknown session, exhausted corp-1 needs 0 RPCs; only uncached home-1 is probed.
        let (outcome, reqs) = state.plan_session_lookup("sess-other", &hosts, None, false);
        assert_eq!(outcome, RemoteSessionLookupOutcome::Pending);
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].host_id, "home-1");
        assert_eq!(reqs[0].cursor, None);
    }

    #[test]
    fn deep_link_session_lookup_paginates_unopened_hosts_waits_for_connecting_and_cancels() {
        let mut hosts = vec![
            sample_host("corp-1", "Corp 1", HostConnState::Online, 3),
            sample_host("lab-2", "Lab 2", HostConnState::Connecting, 1),
            sample_host("gone-3", "Gone 3", HostConnState::Stopped, 1),
        ];
        hosts[2].stop_reason = Some(StopReason::Removed);

        let mut state = State::default();
        let (outcome, reqs) =
            state.plan_session_lookup("sess-page-2", &hosts, Some("self-0"), false);
        assert_eq!(outcome, RemoteSessionLookupOutcome::Pending);
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].host_id, "corp-1");
        state.record_probe_started(&reqs[0], Some(101));

        // Page 1 misses and returns a next cursor -> lookup continues to page 2.
        let page1 = Ok(json!({
            "action": "workspacePage",
            "hostId": "corp-1",
            "kind": "sessions",
            "items": [{ "id": "sess-page-1", "title": "Older" }],
            "next": "g3:60",
            "total": 90,
        }));
        let action = state.apply_session_lookup_reply(101, &page1, &hosts, Some("self-0"));
        let LookupReplyAction::Continue(next_req) = action else {
            panic!("expected pagination continuation, got {action:?}");
        };
        assert_eq!(next_req.host_id, "corp-1");
        assert_eq!(next_req.cursor.as_deref(), Some("g3:60"));
        assert_eq!(next_req.pages_fetched, 1);
        state.record_probe_started(&next_req, Some(102));

        // Page 2 misses with no next cursor -> corp-1 settles, but lab-2 is still Connecting.
        let page2 = Ok(json!({
            "action": "workspacePage",
            "hostId": "corp-1",
            "kind": "sessions",
            "items": [{ "id": "sess-other", "title": "Other" }],
            "total": 2,
        }));
        assert_eq!(
            state.apply_session_lookup_reply(102, &page2, &hosts, Some("self-0")),
            LookupReplyAction::Consumed
        );
        let (outcome, reqs) =
            state.plan_session_lookup("sess-page-2", &hosts, Some("self-0"), false);
        assert_eq!(outcome, RemoteSessionLookupOutcome::Pending);
        assert!(reqs.is_empty());

        // lab-2 finishes connecting and comes Online -> lookup probes lab-2 and finds the session.
        hosts[1].state = HostConnState::Online;
        hosts[1].online = true;
        hosts[1].generation = Some(4);
        let (outcome, reqs) =
            state.plan_session_lookup("sess-page-2", &hosts, Some("self-0"), false);
        assert_eq!(outcome, RemoteSessionLookupOutcome::Pending);
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].host_id, "lab-2");
        state.record_probe_started(&reqs[0], Some(103));

        let lab_hit = Ok(json!({
            "action": "workspacePage",
            "hostId": "lab-2",
            "kind": "sessions",
            "items": [{ "id": "sess-page-2", "title": "Target on Lab 2" }],
            "total": 1,
        }));
        assert_eq!(
            state.apply_session_lookup_reply(103, &lab_hit, &hosts, Some("self-0")),
            LookupReplyAction::Consumed
        );
        let (outcome, reqs) =
            state.plan_session_lookup("sess-page-2", &hosts, Some("self-0"), false);
        assert_eq!(outcome, RemoteSessionLookupOutcome::Found("lab-2".into()));
        assert!(reqs.is_empty());

        // Cancellation absorbs late replies silently instead of leaking them as unknown tokens.
        let (outcome, reqs) =
            state.plan_session_lookup("sess-cancel", &hosts, Some("self-0"), false);
        assert_eq!(outcome, RemoteSessionLookupOutcome::Pending);
        state.record_probe_started(&reqs[0], Some(201));
        state.clear_session_lookup();
        assert_eq!(
            state.apply_session_lookup_reply(201, &lab_hit, &hosts, Some("self-0")),
            LookupReplyAction::Consumed
        );
        // Key decryption failure short-circuits immediately to NotFound without probing.
        let (outcome, reqs) = state.plan_session_lookup("sess-any", &hosts, Some("self-0"), true);
        assert_eq!(outcome, RemoteSessionLookupOutcome::NotFound);
        assert!(reqs.is_empty());
    }

    #[test]
    fn deep_link_session_lookup_resumes_from_background_cursor_and_handles_generation_changes() {
        let mut hosts = vec![sample_host("corp-1", "Corp 1", HostConnState::Online, 2)];
        let mut state = State::default();

        // Background cache has page 1 (without target) plus a next cursor: probe resumes at cursor.
        let bg_corp = PageKey::new(
            "corp-1",
            WorkspaceKind::Sessions,
            PageChannel::Background,
            "",
        );
        state.pages.insert(
            bg_corp,
            PageCache {
                items: vec![WorkspaceItem {
                    id: "sess-1".into(),
                    title: "First".into(),
                    updated_at: Some(10),
                    target: Some("sessions".into()),
                    ..Default::default()
                }],
                next: Some("g2:60".into()),
                total: Some(80),
                generation: Some(2),
                loaded: true,
                ..Default::default()
            },
        );
        let (outcome, reqs) = state.plan_session_lookup("sess-75", &hosts, None, false);
        assert_eq!(outcome, RemoteSessionLookupOutcome::Pending);
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].cursor.as_deref(), Some("g2:60"));
        assert_eq!(reqs[0].pages_fetched, 1);
        state.record_probe_started(&reqs[0], Some(301));

        // Host reconnects with a newer generation before token 301 returns -> stale token is
        // cancelled and a fresh probe starts from page 1 for generation 3.
        hosts[0].generation = Some(3);
        let (outcome, reqs) = state.plan_session_lookup("sess-75", &hosts, None, false);
        assert_eq!(outcome, RemoteSessionLookupOutcome::Pending);
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].generation, Some(3));
        assert_eq!(reqs[0].cursor, None);
        state.record_probe_started(&reqs[0], Some(302));

        let stale_reply = Ok(json!({
            "action": "workspacePage",
            "hostId": "corp-1",
            "kind": "sessions",
            "items": [],
            "total": 0,
        }));
        assert_eq!(
            state.apply_session_lookup_reply(301, &stale_reply, &hosts, None),
            LookupReplyAction::Consumed
        );
        // Active probe 302 settles with Failed on error, then workspaceChanged allows re-probe.
        assert_eq!(
            state.apply_session_lookup_reply(302, &Err("request_failed".into()), &hosts, None),
            LookupReplyAction::Consumed
        );
        let (outcome, reqs) = state.plan_session_lookup("sess-75", &hosts, None, false);
        assert_eq!(outcome, RemoteSessionLookupOutcome::Failed);
        assert!(reqs.is_empty());

        state.invalidate_host("corp-1", Some(WorkspaceKind::Sessions));
        let (outcome, reqs) = state.plan_session_lookup("sess-75", &hosts, None, false);
        assert_eq!(outcome, RemoteSessionLookupOutcome::Pending);
        assert_eq!(reqs.len(), 1);
    }

    #[test]
    fn include_archived_and_plugin_result_items_are_isolated_and_serialized_strictly() {
        // Wire request omits includeArchived when false or unsupported, includes true when supported.
        assert_eq!(
            workspace_page_request_with_options(
                "h1",
                WorkspaceKind::Sessions,
                "deploy",
                None,
                true
            ),
            json!({
                "action": "workspacePage",
                "hostId": "h1",
                "kind": "sessions",
                "query": "deploy",
                "includeArchived": true,
            })
        );
        assert_eq!(
            workspace_page_request_with_options("h1", WorkspaceKind::Tasks, "deploy", None, true),
            json!({
                "action": "workspacePage",
                "hostId": "h1",
                "kind": "tasks",
                "query": "deploy",
            })
        );

        // Toggling include_archived prunes opposite-toggle search cache without touching background.
        let mut state = State::default();
        let bg_key = PageKey::new("h1", WorkspaceKind::Sessions, PageChannel::Background, "");
        let active_key = PageKey::new_with_archived(
            "h1",
            WorkspaceKind::Sessions,
            PageChannel::Search,
            "deploy",
            false,
        );
        let archived_key = PageKey::new_with_archived(
            "h1",
            WorkspaceKind::Sessions,
            PageChannel::Search,
            "deploy",
            true,
        );
        state.pages.insert(bg_key.clone(), PageCache::default());
        state.set_active_search_query("h1", WorkspaceKind::Sessions, "deploy", false);
        state.pages.insert(active_key.clone(), PageCache::default());
        state.set_active_search_query("h1", WorkspaceKind::Sessions, "deploy", true);
        state
            .pages
            .insert(archived_key.clone(), PageCache::default());
        assert!(state.pages.contains_key(&bg_key));
        assert!(!state.pages.contains_key(&active_key));
        assert!(state.pages.contains_key(&archived_key));

        // Deserializes archived session & plugin_result payloads cleanly.
        let reply: WorkspacePageReply = serde_json::from_value(json!({
            "action": "workspacePage",
            "hostId": "h1",
            "kind": "search",
            "items": [
                {
                    "id": "sess-arch-1",
                    "title": "Old deploy",
                    "archived": true,
                    "status": "archived",
                    "target": "sessions"
                },
                {
                    "id": "p0123456789ab/issues/0:ISS-42",
                    "title": "Fix pipeline",
                    "project": "Tracker",
                    "status": "Issues",
                    "target": "plugin_result",
                    "pluginId": "p0123456789ab",
                    "entryId": "issues",
                    "rowId": "ISS-42",
                    "view": "issue-detail",
                    "params": { "issueId": "ISS-42" }
                }
            ],
            "total": 2
        }))
        .expect("valid reply");
        assert!(reply.items[0].archived);
        assert_eq!(
            reply.items[1].resolved_target(WorkspaceKind::Search),
            "plugin_result"
        );
        assert_eq!(reply.items[1].plugin_id.as_deref(), Some("p0123456789ab"));
        assert_eq!(reply.items[1].view.as_deref(), Some("issue-detail"));
        assert_eq!(
            reply.items[1].params.get("issueId").map(String::as_str),
            Some("ISS-42")
        );
    }
}
