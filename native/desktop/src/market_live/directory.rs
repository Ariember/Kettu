use super::LiveDetailPayload;
use super::skills::markdown::CachedSkillMarkdown;
use super::{LiveCommunityData, LiveCommunityItem, MarketOverview, PendingSlot, RemoteSourceState};
use crate::{
    Page, Workbench,
    catalog::{MarketKindFilter, MarketSort, MarketSpace},
};
use gpui::{Context, Task, Window};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashSet},
    time::Duration,
};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Scope {
    query: String,
    kind: MarketKindFilter,
    sort: MarketSort,
    tier: Option<u8>,
    publisher: Option<String>,
    category: Option<String>,
}

impl Scope {
    fn uses_overview(&self) -> bool {
        self.query.is_empty()
            && self.kind == MarketKindFilter::All
            && self.publisher.is_none()
            && self.category.is_none()
            && self.tier.is_none()
            && matches!(self.sort, MarketSort::Popular | MarketSort::Az)
    }

    fn request(&self, cursor: Option<&str>, refresh: bool) -> Value {
        let mut value = json!({"action":"communityPage"});
        let kind = match self.kind {
            MarketKindFilter::All => None,
            MarketKindFilter::Plugins => Some("agent-plugin"),
            MarketKindFilter::Skills => Some("skill"),
            MarketKindFilter::Mcp => Some("mcp-server"),
            MarketKindFilter::Workflows => Some("workflow"),
        };
        if let Some(kind) = kind {
            value["kind"] = kind.into();
        }
        if !self.query.is_empty() {
            value["q"] = self.query.clone().into();
        }
        if let Some(publisher) = &self.publisher {
            value["publisher"] = publisher.clone().into();
        }
        if let Some(category) = &self.category {
            value["category"] = category.clone().into();
        }
        if let Some(tier) = self.tier {
            value["runtimeTier"] = tier.into();
        }
        if let Some(cursor) = cursor {
            value["cursor"] = cursor.into();
        }
        if refresh {
            value["refresh"] = true.into();
        }
        match self.sort {
            MarketSort::Popular | MarketSort::Az => {}
            MarketSort::Recent => value["sort"] = "recent".into(),
            MarketSort::Official => value["sort"] = "official".into(),
        }
        value
    }
}

#[derive(Default)]
pub(crate) struct State {
    scope: Option<Scope>,
    page: Option<LiveCommunityData>,
    pending: Option<PendingSlot>,
    seen: HashSet<String>,
    refresh: bool,
    pub(crate) error: Option<String>,
    pub(crate) publisher: Option<String>,
    pub(crate) category: Option<String>,
    pub(crate) tier: Option<u8>,
    pub(crate) categories: BTreeSet<String>,
    search_origin: Option<MarketKindFilter>,
    pub(super) debounce: Option<Task<()>>,
    translation_pending: Option<PendingSlot>,
    pub(crate) translation: Option<String>,
    pub(crate) translation_error: Option<String>,
    pub(crate) original: bool,
    document_source: String,
    document_task: Option<Task<()>>,
    pub(crate) document: Option<CachedSkillMarkdown>,
}

#[derive(Deserialize)]
struct Translation {
    translation: String,
}

impl State {
    pub(crate) fn loading(&self) -> bool {
        self.pending.is_some()
    }
    pub(crate) fn translating(&self) -> bool {
        self.translation_pending.is_some()
    }
    pub(crate) fn clear_translation(&mut self) {
        self.document_task = None;
        self.document = None;
        self.document_source.clear();
        self.translation_pending = None;
        self.translation = None;
        self.translation_error = None;
        self.original = false;
    }
    pub(crate) fn leave_filters(&mut self) {
        // An explicit navigation supersedes the tab saved when search started.
        self.search_origin = None;
        self.debounce = None;
        self.publisher = None;
        self.category = None;
        self.categories.clear();
        self.tier = None;
        self.clear_page();
    }
    pub(crate) fn clear_page(&mut self) {
        self.scope = None;
        self.page = None;
        self.pending = None;
        self.seen.clear();
        self.error = None;
        self.refresh = false;
    }
    fn search_kind(
        &mut self,
        space: MarketSpace,
        current: MarketKindFilter,
        searching: bool,
    ) -> MarketKindFilter {
        if !searching {
            return self.search_origin.take().unwrap_or(current);
        }
        if self.search_origin.is_none() {
            self.search_origin = Some(current);
            if space != MarketSpace::Discover || self.publisher.is_some() {
                return MarketKindFilter::All;
            }
        }
        current
    }
    pub(super) fn refresh(&mut self) {
        self.clear_page();
        self.refresh = true;
    }
    fn include_categories(&mut self, items: &[LiveCommunityItem]) {
        self.categories.extend(
            items
                .iter()
                .filter_map(|item| item.category.clone())
                .filter(|s| {
                    !s.is_empty()
                        && s.len() <= 64
                        && s.as_bytes()[0].is_ascii_alphanumeric()
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                }),
        );
    }
    fn append(&mut self, mut page: LiveCommunityData) {
        let base = self.page.get_or_insert_default();
        if let Some(cursor) = base.next.as_ref() {
            self.seen.insert(cursor.clone());
        }
        if page
            .next
            .as_ref()
            .is_some_and(|next| self.seen.contains(next))
        {
            page.next = None;
            self.error = Some("request_failed".into());
        }
        let mut ids: HashSet<String> = base.items.iter().map(|item| item.id.clone()).collect();
        base.items.extend(
            page.items
                .into_iter()
                .filter(|item| ids.insert(item.id.clone())),
        );
        base.next = page.next;
        base.total = page.total.or(base.total);
        base.personal_error |= page.personal_error;
        base.has_error = page.has_error;
        base.signed_in = page.signed_in;
        if !page.yours.is_empty() {
            base.yours = page.yours;
        }
    }
}

impl Workbench {
    pub(crate) fn show_market_publisher(
        &mut self,
        publisher: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_live_market_detail(cx);
        if let Some(input) = &self.catalog.inputs.market_search {
            input.update(cx, |field, cx| field.set_value("", window, cx));
        }
        self.live_market.directory.leave_filters();
        self.live_market.directory.publisher = Some(publisher);
        self.live_market.discover_kind = Some(MarketKindFilter::All);
        self.live_market.space = Some(MarketSpace::Discover);
        self.live_market.expanded_section = None;
        self.live_market.sort = MarketSort::Popular;
        cx.notify();
    }

    pub(crate) fn schedule_market_search(&mut self, query: String, cx: &mut Context<Self>) {
        if self.live.is_none() {
            return;
        }
        let query = query.trim().to_owned();
        let space = self.live_market.current_space();
        let kind = self.live_market.current_discover_kind();
        let kind = self
            .live_market
            .directory
            .search_kind(space, kind, !query.is_empty());
        self.live_market.discover_kind = Some(kind);
        self.live_market.directory.debounce = None;
        self.live_market.search_pending = None;
        self.live_market.search_result = None;
        self.live_market.search_error = None;
        self.live_market.last_searched_query.clear();
        self.live_market.directory.clear_page();
        if query.is_empty() {
            return;
        }
        self.live_market.sort_menu_open = false;
        self.live_market.inbox_drawer_open = false;
        self.catalog.add_menu_open = false;
        if self.page == Page::Marketplace {
            if self.is_market_views_open() {
                self.clear_active_plugin_sidebar_page();
                self.close_market_views(cx);
            }
            if self.is_market_servers_open() {
                self.close_market_servers(cx);
            }
            match self.live_market.extension_panel.take() {
                Some(super::ExtensionPanel::Skills) => self.close_market_skills(cx),
                Some(super::ExtensionPanel::Computers) => self.close_market_computers(cx),
                _ => {}
            }
        }
        let active = self.active;
        self.live_market.directory.debounce = Some(cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(240))
                .await;
            if let Some(view) = view.upgrade() {
                view.update(cx, |this, cx| {
                    this.live_market.directory.debounce = None;
                    if this.active == active
                        && this.page == Page::Marketplace
                        && this.live_market.current_discover_kind() == kind
                        && this
                            .catalog
                            .inputs
                            .market_search
                            .as_ref()
                            .is_some_and(|input| input.read(cx).value().trim() == query)
                    {
                        this.request_live_market_search(query, kind, cx);
                    }
                    cx.notify();
                });
            }
        }));
    }

    pub(crate) fn sync_market_directory(&mut self, query: &str, cx: &mut Context<Self>) {
        let Some(overview) = self.live_market.overview.as_ref() else {
            return;
        };
        if !overview.cloud_enabled {
            self.live_market.directory.clear_page();
            return;
        }
        let kind = self.live_market.current_discover_kind();
        let state = &mut self.live_market.directory;
        let searching = !query.is_empty();
        let scope = Scope {
            query: query.to_owned(),
            kind,
            sort: if searching {
                MarketSort::Popular
            } else {
                self.live_market.sort
            },
            tier: if !searching && kind == MarketKindFilter::Plugins {
                state.tier
            } else {
                None
            },
            category: if !searching {
                state.category.clone()
            } else {
                None
            },
            publisher: if !searching {
                state.publisher.clone()
            } else {
                None
            },
        };
        let changed = state.scope.as_ref() != Some(&scope);
        if changed {
            state.pending = None;
            state.seen.clear();
            state.page = None;
            state.error = None;
            state.scope = Some(scope.clone());
        }
        if searching {
            if let Some(result) = self
                .live_market
                .search_result
                .as_ref()
                .filter(|r| r.query == query && r.kind == super::kind_filter_wire(kind))
                && state.page.is_none()
            {
                state.page = Some(LiveCommunityData {
                    items: result.community.clone(),
                    next: result.next.clone(),
                    total: result.total,
                    has_error: result.community_has_error,
                    ..Default::default()
                });
            }
            return;
        }
        if scope.uses_overview()
            && state.page.is_none()
            && overview.remote.community == RemoteSourceState::Ready
        {
            state.page = Some(overview.community.clone());
        }
        if !scope.uses_overview() && changed {
            self.request_directory_page(cx);
        }
    }

    pub(crate) fn directory_items<'a>(
        &'a self,
        overview: &'a MarketOverview,
    ) -> &'a [LiveCommunityItem] {
        let state = &self.live_market.directory;
        if let Some(page) = &state.page {
            &page.items
        } else if state
            .scope
            .as_ref()
            .is_some_and(|scope| !scope.uses_overview())
        {
            &[]
        } else {
            &overview.community.items
        }
    }

    pub(crate) fn directory_data<'a>(
        &'a self,
        overview: &'a MarketOverview,
    ) -> Option<&'a LiveCommunityData> {
        let state = &self.live_market.directory;
        if state.scope.as_ref().is_none_or(Scope::uses_overview) {
            Some(&overview.community)
        } else {
            state.page.as_ref()
        }
    }

    pub(crate) fn directory_status(&self, overview: &MarketOverview) -> RemoteSourceState {
        let state = &self.live_market.directory;
        if state.scope.as_ref().is_none_or(Scope::uses_overview) {
            return overview.remote.community;
        }
        match &state.page {
            Some(page) if page.has_error && page.items.is_empty() => RemoteSourceState::Error,
            Some(_) => RemoteSourceState::Ready,
            None if state.error.is_some() => RemoteSourceState::Error,
            None => RemoteSourceState::Loading,
        }
    }

    pub(crate) fn directory_progress(&self) -> Option<(usize, Option<usize>, bool)> {
        let page = self.live_market.directory.page.as_ref()?;
        Some((page.items.len(), page.total, page.next.is_some()))
    }

    pub(crate) fn request_directory_page(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.live_market.directory;
        if state.pending.is_some() {
            return;
        }
        let Some(scope) = &state.scope else { return };
        let cursor = state.page.as_ref().and_then(|page| page.next.as_deref());
        if cursor.is_none() && state.page.is_some() && state.error.is_none() {
            return;
        }
        let refresh = state.refresh || state.error.is_some();
        let payload = scope.request(cursor, refresh);
        if cursor.is_none() {
            state.page = None;
            state.seen.clear();
        }
        state.refresh = false;
        state.error = None;
        let id = self.active;
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.directory.pending = Some(PendingSlot { id, token });
        } else {
            self.live_market.directory.error = Some("request_failed".into());
        }
        cx.notify();
    }

    pub(super) fn sync_market_document(&mut self, cx: &mut Context<Self>) {
        let directory = &mut self.live_market.directory;
        let text = match self
            .live_market
            .detail_data
            .as_ref()
            .and_then(|res| res.detail.as_ref())
        {
            Some(LiveDetailPayload::Community { about, .. }) => directory
                .translation
                .as_deref()
                .filter(|_| !directory.original)
                .or(about.as_deref())
                .unwrap_or_default(),
            Some(
                LiveDetailPayload::Skill {
                    markdown_preview, ..
                }
                | LiveDetailPayload::BuiltinSkill {
                    markdown_preview, ..
                },
            ) => markdown_preview.as_str(),
            _ => "",
        };
        if directory.document_source == text {
            return;
        }
        directory.document_task = None;
        directory.document = None;
        directory.document_source = text.to_owned();
        if text.is_empty() {
            return;
        }
        let body = text.to_owned();
        directory.document_task = Some(cx.spawn(async move |this, cx| {
            let (body, parsed) = cx
                .background_executor()
                .spawn(async move {
                    let doc = CachedSkillMarkdown::parse(&body);
                    (body, doc)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let state = &mut this.live_market.directory;
                if state.document_source == body {
                    state.document = Some(parsed);
                    cx.notify();
                }
            });
        }));
    }

    pub(crate) fn translate_market_description(&mut self, text: &str, cx: &mut Context<Self>) {
        let state = &mut self.live_market.directory;
        if state.translating() {
            return;
        }
        if state.translation.is_some() {
            state.original = !state.original;
            self.sync_market_document(cx);
        } else {
            state.translation_error = None;
            let id = self.active;
            let payload = json!({"action":"translateListing","text":text});
            if let Some(token) = self.send_service("market", id, payload, cx) {
                self.live_market.directory.translation_pending = Some(PendingSlot { id, token });
            } else {
                self.live_market.directory.translation_error = Some("request_failed".into());
            }
        }
        cx.notify();
    }

    pub(super) fn receive_market_directory(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let state = &mut self.live_market.directory;
        let active = self.active == id && self.live_market.bound_row == Some(id);
        if state
            .translation_pending
            .take_if(|p| p.id == id && p.token == token)
            .is_some()
        {
            if !active {
                return true;
            }
            match result.as_ref().map_err(Clone::clone).and_then(|value| {
                serde_json::from_value::<Translation>(value.clone())
                    .map_err(|_| "request_failed".to_owned())
            }) {
                Ok(response) if !response.translation.is_empty() => {
                    state.translation = Some(response.translation);
                    self.sync_market_document(cx);
                }
                Ok(_) => state.translation_error = Some("request_failed".into()),
                Err(error) => state.translation_error = Some(error),
            }
            cx.notify();
            return true;
        }
        if state
            .pending
            .take_if(|p| p.id == id && p.token == token)
            .is_none()
        {
            return false;
        }
        if !active {
            return true;
        }
        match result.as_ref().map_err(Clone::clone).and_then(|value| {
            serde_json::from_value::<LiveCommunityData>(value.clone())
                .map_err(|_| "request_failed".to_owned())
        }) {
            Ok(data) if data.has_error && data.items.is_empty() => {
                state.error = Some("request_failed".into())
            }
            Ok(data) => {
                if state
                    .scope
                    .as_ref()
                    .is_some_and(|scope| scope.query.is_empty())
                {
                    state.include_categories(&data.items);
                }
                state.append(data);
                if let Some(scope) = &state.scope
                    && !scope.query.is_empty()
                    && let Some(page) = &state.page
                    && let Some(result) = self.live_market.search_result.as_mut().filter(|r| {
                        r.query == scope.query && r.kind == super::kind_filter_wire(scope.kind)
                    })
                {
                    result.community = page.items.clone();
                    result.total = page.total;
                    result.next = page.next.clone();
                    result.community_has_error = page.has_error;
                }
            }
            Err(code) => state.error = Some(code),
        }
        cx.notify();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn page(ids: &[&str], next: Option<&str>) -> LiveCommunityData {
        serde_json::from_value(json!({"items":ids.iter().map(|id|json!({"id":id,"slug":"demo","handle":"test","name":"demo","kind":"agent-plugin"})).collect::<Vec<_>>(),"next":next,"total":5})).unwrap()
    }

    #[test]
    fn search_chips_are_temporary_and_navigation_wins_over_restoring_the_tab() {
        use MarketKindFilter::{All, Mcp, Plugins, Skills};
        use MarketSpace::{Discover, Installed};
        let mut state = State::default();
        assert_eq!(state.search_kind(Discover, Skills, true), Skills);
        assert_eq!(state.search_kind(Discover, Mcp, true), Mcp);
        assert_eq!(state.search_kind(Discover, Mcp, false), Skills);
        assert_eq!(state.search_kind(Installed, Skills, true), All);
        assert_eq!(state.search_kind(Installed, Plugins, true), Plugins);
        state.leave_filters();
        assert_eq!(state.search_kind(Discover, Mcp, false), Mcp);
    }

    #[test]
    fn pages_keep_service_order_and_stop_cursor_cycles() {
        let mut state = State::default();
        state.append(page(&["a", "b"], Some("one")));
        state.append(page(&["b", "c"], Some("two")));
        state.append(page(&["d", "a"], Some("one")));
        let data = state.page.unwrap();
        assert_eq!(
            data.items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
            ["a", "b", "c", "d"]
        );
        assert!(data.next.is_none());
        assert_eq!(data.total, Some(5));
        assert!(state.error.is_some());
    }

    #[test]
    fn request_retains_scope_without_null_fields() {
        let mut scope = Scope {
            query: "".into(),
            kind: MarketKindFilter::Plugins,
            sort: MarketSort::Recent,
            tier: Some(3),
            publisher: Some("example".into()),
            category: Some("tools".into()),
        };
        assert_eq!(
            scope.request(Some("cursor"), false),
            json!({"action":"communityPage","cursor":"cursor","publisher":"example","kind":"agent-plugin","sort":"recent","runtimeTier":3,"category":"tools"})
        );
        scope.kind = MarketKindFilter::All;
        scope.query = "Git".into();
        scope.publisher = None;
        scope.category = None;
        scope.tier = None;
        scope.sort = MarketSort::Popular;
        assert_eq!(
            scope.request(None, true),
            json!({"action":"communityPage","q":"Git","refresh":true})
        );
    }
}
