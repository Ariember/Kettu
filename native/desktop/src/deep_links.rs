//! Native `kettu://` deep-link coordinator, cold-start hydration queue, and navigation
//! dispatcher matching upstream `src/main/deep-link.ts`, `src/shared/deep-link-navigation.ts`,
//! and `src/renderer/src/app/commands.ts`.

pub(crate) mod instance;
pub(crate) mod parse;

use crate::{
    Page, Workbench,
    hosts_live::{HostConnState, HostItem, index::RemoteSessionLookupOutcome},
    providers_live::{AuthKind, Protocol, ProtocolFlags, ProviderEditor},
    session::Session,
    settings::SectionId,
    ui::Theme,
};
use async_channel::Receiver;
use gpui::{Context, Window};
use std::time::{Duration, Instant};

pub(crate) use instance::ForwardedLaunch;
pub(crate) use parse::{
    NavigationTarget, ParsedDeepLink, ProjectResolution, ProviderImportError, ProviderImportLink,
    RegisteredProjectRef, is_kettu_deep_link, normalize_navigation_project_path, parse_deep_link,
    redact_kettu_deep_link, resolve_registered_project_target,
};

const LOCAL_TIMEOUT: Duration = Duration::from_secs(10);
const REMOTE_TIMEOUT: Duration = Duration::from_secs(15);
const POLL_INTERVAL: Duration = Duration::from_millis(150);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HostScope {
    Any,
    Local,
    Remote(String),
}

pub(crate) fn normalize_host_scope(
    host_id: Option<&str>,
    self_device_id: Option<&str>,
) -> HostScope {
    let Some(raw) = host_id else {
        return HostScope::Any;
    };
    if raw == "local" || raw == "self" || self_device_id == Some(raw) {
        HostScope::Local
    } else {
        HostScope::Remote(raw.to_owned())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DeepLinkFailure {
    SessionNotFound,
    ProjectNotFound,
    ProjectAmbiguous,
    HostUnavailable,
    HostOffline,
    TimedOut,
}

impl DeepLinkFailure {
    fn message(self, t: Theme) -> &'static str {
        match self {
            Self::SessionNotFound => t.tr("Session not found.", "未找到该会话。"),
            Self::ProjectNotFound => t.tr(
                "That project is not registered in Kettu.",
                "该项目尚未添加到 Kettu。",
            ),
            Self::ProjectAmbiguous => t.tr(
                "Multiple registered projects match that link.",
                "有多个已添加项目匹配该链接。",
            ),
            Self::HostUnavailable => t.tr("That computer is not available.", "该电脑当前不可用。"),
            Self::HostOffline => t.tr("This computer is offline.", "这台电脑已离线。"),
            Self::TimedOut => t.tr(
                "Timed out waiting to open the link.",
                "等待打开链接超时，请稍后重试。",
            ),
        }
    }
}

fn provider_import_error_message(reason: ProviderImportError, t: Theme) -> &'static str {
    match reason {
        ProviderImportError::InvalidEndpoint => t.tr(
            "The provider import link contains an invalid endpoint URL.",
            "导入链接包含无效的接口地址。",
        ),
        ProviderImportError::MissingTarget => t.tr(
            "The provider import link does not specify a preset or endpoint.",
            "导入链接未指定预设或接口地址。",
        ),
        ProviderImportError::TooLong => {
            t.tr("The provider import link is too long.", "导入链接过长。")
        }
        _ => t.tr("Invalid provider import link.", "无效的服务商导入链接。"),
    }
}

struct PendingNavigation {
    target: NavigationTarget,
    started_at: Instant,
    deadline: Instant,
    requested_hosts: bool,
    extended_for_remote: bool,
}

struct PendingProviderImport {
    draft: ProviderImportLink,
    deadline: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RemoteHostDecision {
    Wait,
    Ready,
    Unavailable,
    Offline,
}

fn classify_remote_host(host: Option<&HostItem>) -> RemoteHostDecision {
    match host {
        None => RemoteHostDecision::Unavailable,
        Some(h) if h.is_removed() => RemoteHostDecision::Unavailable,
        Some(h) if h.online => RemoteHostDecision::Ready,
        Some(h) if h.state == HostConnState::Connecting => RemoteHostDecision::Wait,
        Some(_) => RemoteHostDecision::Offline,
    }
}

#[derive(Default)]
pub(crate) struct State {
    pending_nav: Option<PendingNavigation>,
    pending_provider: Option<PendingProviderImport>,
    polling: bool,
    automatic_navigation_depth: usize,
}

impl State {
    pub(crate) fn has_pending(&self) -> bool {
        self.pending_nav.is_some() || self.pending_provider.is_some()
    }

    pub(crate) fn cancel_navigation(&mut self) {
        self.pending_nav = None;
    }

    pub(crate) fn cancel_provider_import(&mut self) {
        self.pending_provider = None;
    }

    /// Cancels pending cold-start deep-link navigation on user-initiated navigation
    /// while ignoring automatic navigation triggered by deep-link dispatch or host cleanup.
    pub(crate) fn on_manual_navigation(&mut self, cancel_provider: bool) {
        if self.automatic_navigation_depth > 0 {
            return;
        }
        self.pending_nav = None;
        if cancel_provider {
            self.pending_provider = None;
        }
    }

    fn enter_automatic_navigation(&mut self) {
        self.automatic_navigation_depth = self.automatic_navigation_depth.saturating_add(1);
    }

    fn leave_automatic_navigation(&mut self) {
        self.automatic_navigation_depth = self.automatic_navigation_depth.saturating_sub(1);
    }
}

fn pick_project_navigation_session_index(
    sessions: &[Session],
    project_path: &str,
    folders: &[String],
) -> Option<usize> {
    let primary = normalize_navigation_project_path(project_path);
    let extra: Vec<String> = folders
        .iter()
        .map(|f| normalize_navigation_project_path(f))
        .collect();
    sessions
        .iter()
        .enumerate()
        .filter(|(_, s)| {
            !s.archived
                && !s.is_draft()
                && s.session_available()
                && !s.project.is_empty()
                && !matches!(
                    s.live.source.origin.as_deref(),
                    Some("subagent" | "bot_main")
                )
                && {
                    let sp = normalize_navigation_project_path(&s.project);
                    sp == primary || extra.iter().any(|f| *f == sp)
                }
        })
        .max_by_key(|(_, s)| {
            (
                s.host_info.updated_at.unwrap_or(i64::MIN),
                s.started_at
                    .map(|t| t.unix_timestamp_nanos())
                    .unwrap_or(i128::MIN),
            )
        })
        .map(|(idx, _)| idx)
}

fn host_of_http_url(raw: &str) -> Option<String> {
    url::Url::parse(raw)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
}

impl Workbench {
    /// Runs automatic navigation (deep-link dispatch or background session removal) without
    /// cancelling a pending cold-start deep link.
    pub(crate) fn with_automatic_deep_link_navigation<R>(
        &mut self,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        self.deep_links.enter_automatic_navigation();
        let out = f(self);
        self.deep_links.leave_automatic_navigation();
        out
    }

    /// Attaches the forwarded-launch receiver (second-instance IPC and macOS `open-url`)
    /// to this main workbench window.
    pub(crate) fn attach_forwarded_launches(
        &mut self,
        rx: Receiver<ForwardedLaunch>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |weak, cx| {
            while let Ok(launch) = rx.recv().await {
                let Some(view) = weak.upgrade() else { break };
                let should_activate = launch.activate;
                if cx
                    .update(|window, cx| {
                        if should_activate {
                            cx.activate(true);
                            window.activate_window();
                        }
                        view.update(cx, |this, cx| {
                            this.receive_forwarded_launch(launch, window, cx);
                        });
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    /// Processes a forwarded launch from a second instance or macOS `open-url` event.
    pub(crate) fn receive_forwarded_launch(
        &mut self,
        launch: ForwardedLaunch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if launch.safe_theme {
            self.settings.launch_safe_theme();
            self.apply_theme(window, cx);
        }
        for url in launch.urls {
            self.handle_deep_link(&url, window, cx);
        }
        cx.notify();
    }

    /// Parses and dispatches a `kettu://` deep link without logging secrets or mutating
    /// unregistered projects.
    pub(crate) fn handle_deep_link(
        &mut self,
        raw_url: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_remote_workspace() {
            return false;
        }
        match parse_deep_link(raw_url) {
            ParsedDeepLink::Ignored | ParsedDeepLink::Unsupported => false,
            ParsedDeepLink::InvalidNavigation(reason) => {
                if cfg!(debug_assertions) {
                    eprintln!(
                        "Ignored invalid kettu deep link ({}): {}",
                        reason.as_str(),
                        redact_kettu_deep_link(raw_url)
                    );
                }
                false
            }
            ParsedDeepLink::InvalidProviderImport(reason) => {
                self.deep_links.cancel_navigation();
                self.clear_remote_session_lookup();
                self.notice(provider_import_error_message(reason, self.theme), cx);
                true
            }
            ParsedDeepLink::Navigation(target) => {
                self.clear_remote_session_lookup();
                let is_remote = match &target {
                    NavigationTarget::Session { host_id, .. }
                    | NavigationTarget::Project { host_id, .. } => matches!(
                        normalize_host_scope(host_id.as_deref(), self.self_device_id()),
                        HostScope::Remote(_)
                    ),
                };
                let timeout = if is_remote {
                    REMOTE_TIMEOUT
                } else {
                    LOCAL_TIMEOUT
                };
                let now = Instant::now();
                self.deep_links.pending_nav = Some(PendingNavigation {
                    target,
                    started_at: now,
                    deadline: now + timeout,
                    requested_hosts: false,
                    extended_for_remote: is_remote,
                });
                self.evaluate_pending_navigation(window, cx);
                self.ensure_deep_link_poll(window, cx);
                true
            }
            ParsedDeepLink::ProviderImport(draft) => {
                self.deep_links.cancel_navigation();
                self.clear_remote_session_lookup();
                self.settings.open_section(SectionId::Providers);
                self.with_automatic_deep_link_navigation(|this| {
                    this.navigate(Page::Settings, window, cx);
                });
                self.load_live_providers(cx);
                self.deep_links.pending_provider = Some(PendingProviderImport {
                    draft,
                    deadline: Instant::now() + LOCAL_TIMEOUT,
                });
                self.evaluate_pending_provider_import(window, cx);
                self.ensure_deep_link_poll(window, cx);
                true
            }
        }
    }

    fn self_device_id(&self) -> Option<&str> {
        self.live_hosts
            .snapshot
            .as_ref()
            .and_then(|s| s.self_device_id.as_deref())
    }

    fn ensure_deep_link_poll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.deep_links.has_pending() || self.deep_links.polling {
            return;
        }
        self.deep_links.polling = true;
        cx.spawn_in(window, async move |weak, cx| {
            loop {
                cx.background_executor().timer(POLL_INTERVAL).await;
                let Some(view) = weak.upgrade() else { break };
                let keep_going = cx
                    .update(|window, cx| {
                        view.update(cx, |this, cx| this.poll_pending_deep_links(window, cx))
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    fn poll_pending_deep_links(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.deep_links.pending_nav.is_some() {
            self.evaluate_pending_navigation(window, cx);
        } else {
            self.clear_remote_session_lookup();
        }
        if self.deep_links.pending_provider.is_some() {
            self.evaluate_pending_provider_import(window, cx);
        }
        if !self.deep_links.has_pending() {
            self.deep_links.polling = false;
            return false;
        }
        true
    }

    fn evaluate_pending_navigation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.deep_links.pending_nav.as_ref() else {
            return;
        };
        let target = pending.target.clone();
        let timed_out = Instant::now() >= pending.deadline;
        let requested_hosts = pending.requested_hosts;

        match target {
            NavigationTarget::Session {
                session_id,
                host_id,
            } => {
                let scope = normalize_host_scope(host_id.as_deref(), self.self_device_id());
                match scope {
                    HostScope::Remote(remote_id) => {
                        if self.live.is_none() {
                            self.deep_links.pending_nav = None;
                            self.notice(DeepLinkFailure::HostUnavailable.message(self.theme), cx);
                            return;
                        }
                        if !self.services_ready() {
                            if timed_out {
                                self.deep_links.pending_nav = None;
                                self.notice(DeepLinkFailure::TimedOut.message(self.theme), cx);
                            }
                            return;
                        }
                        if self.live_hosts.snapshot.is_none() {
                            if !requested_hosts {
                                if let Some(p) = self.deep_links.pending_nav.as_mut() {
                                    p.requested_hosts = true;
                                }
                                self.load_live_hosts(cx);
                            }
                            if timed_out {
                                self.deep_links.pending_nav = None;
                                self.notice(DeepLinkFailure::TimedOut.message(self.theme), cx);
                            }
                            return;
                        }
                        // Re-check self device id now that hosts snapshot arrived.
                        if self.self_device_id() == Some(remote_id.as_str()) {
                            self.deep_links.pending_nav = None;
                            self.open_local_session_deep_link(&session_id, window, cx);
                            return;
                        }
                        let host = self
                            .live_hosts
                            .snapshot
                            .as_ref()
                            .and_then(|s| s.host(&remote_id))
                            .cloned();
                        match classify_remote_host(host.as_ref()) {
                            RemoteHostDecision::Wait => {
                                if timed_out {
                                    self.deep_links.pending_nav = None;
                                    self.notice(DeepLinkFailure::TimedOut.message(self.theme), cx);
                                }
                            }
                            RemoteHostDecision::Unavailable => {
                                self.deep_links.pending_nav = None;
                                self.notice(
                                    DeepLinkFailure::HostUnavailable.message(self.theme),
                                    cx,
                                );
                            }
                            RemoteHostDecision::Offline => {
                                self.deep_links.pending_nav = None;
                                self.notice(DeepLinkFailure::HostOffline.message(self.theme), cx);
                            }
                            RemoteHostDecision::Ready => {
                                self.deep_links.pending_nav = None;
                                if let Some(h) = host {
                                    self.with_automatic_deep_link_navigation(|this| {
                                        this.open_remote_session_deep_link(
                                            h.id, session_id, window, cx,
                                        );
                                    });
                                }
                            }
                        }
                    }
                    HostScope::Local => {
                        if self.live.is_some() && !self.services_ready() {
                            if timed_out {
                                self.deep_links.pending_nav = None;
                                self.notice(DeepLinkFailure::TimedOut.message(self.theme), cx);
                            }
                            return;
                        }
                        self.deep_links.pending_nav = None;
                        self.open_local_session_deep_link(&session_id, window, cx);
                    }
                    HostScope::Any => {
                        if self.live.is_some() && !self.services_ready() {
                            if timed_out {
                                self.deep_links.pending_nav = None;
                                self.clear_remote_session_lookup();
                                self.notice(DeepLinkFailure::TimedOut.message(self.theme), cx);
                            }
                            return;
                        }
                        let local_known = self.sessions.iter().any(|row| {
                            row.session_available()
                                && row.live.session_key() == Some(session_id.as_str())
                        });
                        if local_known {
                            self.deep_links.pending_nav = None;
                            self.clear_remote_session_lookup();
                            self.open_local_session_deep_link(&session_id, window, cx);
                            return;
                        }
                        if let Some(remote_host_id) =
                            self.find_open_remote_host_for_session(&session_id, cx)
                        {
                            self.deep_links.pending_nav = None;
                            self.clear_remote_session_lookup();
                            self.with_automatic_deep_link_navigation(|this| {
                                this.open_remote_session_deep_link(
                                    remote_host_id,
                                    session_id,
                                    window,
                                    cx,
                                );
                            });
                            return;
                        }
                        if self.live.is_none() {
                            self.deep_links.pending_nav = None;
                            self.open_local_session_deep_link(&session_id, window, cx);
                            return;
                        }
                        if self.live_hosts.snapshot.is_none() && !self.live_hosts.failed {
                            if !requested_hosts {
                                if let Some(p) = self.deep_links.pending_nav.as_mut() {
                                    p.requested_hosts = true;
                                }
                                self.load_live_hosts(cx);
                            }
                            if timed_out {
                                self.deep_links.pending_nav = None;
                                self.clear_remote_session_lookup();
                                self.notice(DeepLinkFailure::TimedOut.message(self.theme), cx);
                            }
                            return;
                        }
                        match self.probe_remote_session_deep_link(&session_id, cx) {
                            RemoteSessionLookupOutcome::Found(remote_host_id) => {
                                self.deep_links.pending_nav = None;
                                self.clear_remote_session_lookup();
                                self.with_automatic_deep_link_navigation(|this| {
                                    this.open_remote_session_deep_link(
                                        remote_host_id,
                                        session_id,
                                        window,
                                        cx,
                                    );
                                });
                            }
                            RemoteSessionLookupOutcome::Pending => {
                                let now = Instant::now();
                                let effective_timed_out =
                                    if let Some(p) = self.deep_links.pending_nav.as_mut() {
                                        if !p.extended_for_remote {
                                            p.extended_for_remote = true;
                                            p.deadline = p.started_at + REMOTE_TIMEOUT;
                                        }
                                        now >= p.deadline
                                    } else {
                                        timed_out
                                    };
                                if effective_timed_out {
                                    self.deep_links.pending_nav = None;
                                    self.clear_remote_session_lookup();
                                    self.notice(DeepLinkFailure::TimedOut.message(self.theme), cx);
                                }
                            }
                            RemoteSessionLookupOutcome::NotFound
                            | RemoteSessionLookupOutcome::Failed => {
                                self.deep_links.pending_nav = None;
                                self.clear_remote_session_lookup();
                                self.open_local_session_deep_link(&session_id, window, cx);
                            }
                        }
                    }
                }
            }
            NavigationTarget::Project { path, id, host_id } => {
                let scope = normalize_host_scope(host_id.as_deref(), self.self_device_id());
                match scope {
                    HostScope::Remote(remote_id) => {
                        if self.live.is_none() {
                            self.deep_links.pending_nav = None;
                            self.notice(DeepLinkFailure::HostUnavailable.message(self.theme), cx);
                            return;
                        }
                        if !self.services_ready() {
                            if timed_out {
                                self.deep_links.pending_nav = None;
                                self.notice(DeepLinkFailure::TimedOut.message(self.theme), cx);
                            }
                            return;
                        }
                        if self.live_hosts.snapshot.is_none() {
                            if !requested_hosts {
                                if let Some(p) = self.deep_links.pending_nav.as_mut() {
                                    p.requested_hosts = true;
                                }
                                self.load_live_hosts(cx);
                            }
                            if timed_out {
                                self.deep_links.pending_nav = None;
                                self.notice(DeepLinkFailure::TimedOut.message(self.theme), cx);
                            }
                            return;
                        }
                        if self.self_device_id() == Some(remote_id.as_str()) {
                            self.deep_links.pending_nav = None;
                            self.open_local_project_deep_link(
                                path.as_deref(),
                                id.as_deref(),
                                window,
                                cx,
                            );
                            return;
                        }
                        let host = self
                            .live_hosts
                            .snapshot
                            .as_ref()
                            .and_then(|s| s.host(&remote_id))
                            .cloned();
                        match classify_remote_host(host.as_ref()) {
                            RemoteHostDecision::Wait => {
                                if timed_out {
                                    self.deep_links.pending_nav = None;
                                    self.notice(DeepLinkFailure::TimedOut.message(self.theme), cx);
                                }
                            }
                            RemoteHostDecision::Unavailable => {
                                self.deep_links.pending_nav = None;
                                self.notice(
                                    DeepLinkFailure::HostUnavailable.message(self.theme),
                                    cx,
                                );
                            }
                            RemoteHostDecision::Offline => {
                                self.deep_links.pending_nav = None;
                                self.notice(DeepLinkFailure::HostOffline.message(self.theme), cx);
                            }
                            RemoteHostDecision::Ready => {
                                self.deep_links.pending_nav = None;
                                if let Some(h) = host {
                                    self.with_automatic_deep_link_navigation(|this| {
                                        this.open_remote_project_deep_link(
                                            h.id, path, id, window, cx,
                                        );
                                    });
                                }
                            }
                        }
                    }
                    HostScope::Local | HostScope::Any => {
                        if self.live.is_some() && !self.services_ready() {
                            if timed_out {
                                self.deep_links.pending_nav = None;
                                self.notice(DeepLinkFailure::TimedOut.message(self.theme), cx);
                            }
                            return;
                        }
                        self.deep_links.pending_nav = None;
                        self.open_local_project_deep_link(
                            path.as_deref(),
                            id.as_deref(),
                            window,
                            cx,
                        );
                    }
                }
            }
        }
    }

    pub(crate) fn open_local_session_deep_link(
        &mut self,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_some() {
            if let Some(idx) = self.sessions.iter().position(|row| {
                row.session_available() && row.live.session_key() == Some(session_id)
            }) && self.sessions[idx].live.source.origin.as_deref() == Some("bot_main")
                && let Some(bot_id) = self.sessions[idx].live.source.bot_id.clone()
            {
                self.with_automatic_deep_link_navigation(|this| {
                    this.navigate(Page::Bots, window, cx);
                    this.select_live_bot(bot_id, window, cx);
                    this.ensure_live_bots_loaded(cx);
                });
                return;
            }
            let opened = self.with_automatic_deep_link_navigation(|this| {
                this.open_linked_session(session_id, window, cx)
            });
            if !opened {
                self.notice(DeepLinkFailure::SessionNotFound.message(self.theme), cx);
            }
            return;
        }
        // Demo mode: strictly isolated, match only existing local demo rows if any.
        if let Some(index) = self
            .sessions
            .iter()
            .position(|s| !s.archived && !s.is_draft() && s.title == session_id)
        {
            self.with_automatic_deep_link_navigation(|this| {
                this.open_session(index, window, cx);
            });
        } else {
            self.notice(DeepLinkFailure::SessionNotFound.message(self.theme), cx);
        }
    }

    pub(crate) fn open_local_project_deep_link(
        &mut self,
        path: Option<&str>,
        id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let resolved: ProjectResolution<(String, Vec<String>)> = if let Some(live) = &self.live {
            let refs: Vec<RegisteredProjectRef<'_>> = live
                .projects
                .iter()
                .map(|p| RegisteredProjectRef {
                    path: p.path.as_str(),
                    name: p.name.as_str(),
                    folders: p.folders.as_slice(),
                })
                .collect();
            match resolve_registered_project_target(&refs, path, id) {
                ProjectResolution::Matched(matched_path) => {
                    let folders = live
                        .projects
                        .iter()
                        .find(|p| p.path == matched_path)
                        .map(|p| p.folders.clone())
                        .unwrap_or_default();
                    ProjectResolution::Matched((matched_path.to_owned(), folders))
                }
                ProjectResolution::NotFound => ProjectResolution::NotFound,
                ProjectResolution::Ambiguous => ProjectResolution::Ambiguous,
            }
        } else {
            // Demo mode: read-only lookup against existing demo projects.
            let mut seen = Vec::<String>::new();
            for s in &self.sessions {
                if !s.project.is_empty() && !seen.contains(&s.project) {
                    seen.push(s.project.clone());
                }
            }
            let refs: Vec<RegisteredProjectRef<'_>> = seen
                .iter()
                .map(|p| RegisteredProjectRef {
                    path: p.as_str(),
                    name: p.as_str(),
                    folders: &[],
                })
                .collect();
            match resolve_registered_project_target(&refs, path, id) {
                ProjectResolution::Matched(matched_path) => {
                    ProjectResolution::Matched((matched_path.to_owned(), Vec::new()))
                }
                ProjectResolution::NotFound => ProjectResolution::NotFound,
                ProjectResolution::Ambiguous => ProjectResolution::Ambiguous,
            }
        };

        match resolved {
            ProjectResolution::Matched((project_path, folders)) => {
                if let Some(idx) =
                    pick_project_navigation_session_index(&self.sessions, &project_path, &folders)
                {
                    self.with_automatic_deep_link_navigation(|this| {
                        this.open_session(idx, window, cx);
                    });
                } else {
                    self.with_automatic_deep_link_navigation(|this| {
                        this.new_session(Some(project_path), window, cx);
                    });
                }
            }
            ProjectResolution::NotFound => {
                self.notice(DeepLinkFailure::ProjectNotFound.message(self.theme), cx);
            }
            ProjectResolution::Ambiguous => {
                self.notice(DeepLinkFailure::ProjectAmbiguous.message(self.theme), cx);
            }
        }
    }

    fn evaluate_pending_provider_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.deep_links.pending_provider.as_ref() else {
            return;
        };
        let timed_out = Instant::now() >= pending.deadline;
        if self.live.is_some() && !self.services_ready() {
            if timed_out {
                self.deep_links.pending_provider = None;
                self.notice(DeepLinkFailure::TimedOut.message(self.theme), cx);
            }
            return;
        }
        if self.live_providers.is_busy() {
            if timed_out {
                self.deep_links.pending_provider = None;
                self.notice(DeepLinkFailure::TimedOut.message(self.theme), cx);
            }
            return;
        }
        if self.live_providers.catalog.is_none() {
            self.load_live_providers(cx);
            if timed_out {
                self.deep_links.pending_provider = None;
                self.notice(DeepLinkFailure::TimedOut.message(self.theme), cx);
            }
            return;
        }
        let Some(pending) = self.deep_links.pending_provider.take() else {
            return;
        };
        self.apply_provider_import_draft(pending.draft, window, cx);
    }

    fn apply_provider_import_draft(
        &mut self,
        draft: ProviderImportLink,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(preset_id) = draft.preset_id.as_deref() {
            let preset_index = self.live_providers.catalog.as_ref().and_then(|cat| {
                cat.presets
                    .iter()
                    .position(|p| p.id.eq_ignore_ascii_case(preset_id))
            });
            if let Some(index) = preset_index {
                self.select_provider_preset(index, window, cx);
                if let Some(route_id) = draft.route_id.as_deref()
                    && let Some(selected) = &mut self.live_providers.preset
                    && let Some(route_idx) = selected
                        .preset
                        .routes
                        .iter()
                        .position(|r| r.id.eq_ignore_ascii_case(route_id))
                {
                    selected.route = route_idx;
                    let flags = ProtocolFlags::from_protocols(
                        &selected.target().0.keys().copied().collect::<Vec<_>>(),
                    );
                    if let Some(ProviderEditor::Create { protocols, .. }) =
                        &mut self.live_providers.editor
                    {
                        *protocols = flags;
                    }
                }
                if let Some(name) = draft.name
                    && let Some(input) = self.live_providers.inputs.name.clone()
                {
                    input.update(cx, |s, cx| s.set_value(name, window, cx));
                }
                if !draft.models.is_empty()
                    && let Some(input) = self.live_providers.inputs.initial_models.clone()
                {
                    input.update(cx, |s, cx| s.set_value(draft.models.join(", "), window, cx));
                }
                if let Some(api_key) = draft.api_key
                    && let Some(input) = self.live_providers.inputs.secret_key.clone()
                {
                    input.update(cx, |s, cx| s.set_value(api_key, window, cx));
                }
                cx.notify();
                return;
            }
            if draft.base_url.is_none() && draft.endpoints.is_empty() {
                self.notice(
                    self.theme.tr(
                        "Unknown provider preset in import link.",
                        "导入链接中的服务商预设不受支持。",
                    ),
                    cx,
                );
                return;
            }
        }

        // Custom provider import: pre-fill editor for explicit user review and confirmation.
        self.open_create_provider_editor(window, cx);
        let fallback_name = draft
            .base_url
            .as_deref()
            .or_else(|| draft.endpoints.values().next().map(String::as_str))
            .and_then(host_of_http_url)
            .unwrap_or_default();
        let display_name = draft.name.unwrap_or(fallback_name);
        if !display_name.is_empty()
            && let Some(input) = self.live_providers.inputs.name.clone()
        {
            input.update(cx, |s, cx| s.set_value(display_name, window, cx));
        }

        let mut flags = ProtocolFlags::default();
        let mut set_endpoint = |proto: Protocol, url: String| {
            let target = match proto {
                Protocol::Anthropic => {
                    flags.anthropic = true;
                    self.live_providers.inputs.url_anthropic.clone()
                }
                Protocol::Chat => {
                    flags.chat = true;
                    self.live_providers.inputs.url_chat.clone()
                }
                Protocol::Responses => {
                    flags.responses = true;
                    self.live_providers.inputs.url_responses.clone()
                }
                Protocol::Gemini => {
                    flags.gemini = true;
                    self.live_providers.inputs.url_gemini.clone()
                }
            };
            if let Some(input) = target {
                input.update(cx, |s, cx| s.set_value(url, window, cx));
            }
        };
        if draft.endpoints.is_empty() {
            if let Some(base) = draft.base_url {
                set_endpoint(Protocol::Chat, base);
            }
        } else {
            for (proto, url) in draft.endpoints {
                set_endpoint(proto, url);
            }
        }
        if !flags.any() {
            flags.chat = true;
        }
        if !draft.models.is_empty()
            && let Some(input) = self.live_providers.inputs.initial_models.clone()
        {
            input.update(cx, |s, cx| s.set_value(draft.models.join(", "), window, cx));
        }
        if let Some(api_key) = draft.api_key
            && let Some(input) = self.live_providers.inputs.secret_key.clone()
        {
            input.update(cx, |s, cx| s.set_value(api_key, window, cx));
        }
        self.live_providers.editor = Some(ProviderEditor::Create {
            auth_kind: draft.auth_kind.unwrap_or(AuthKind::Bearer),
            protocols: flags,
            validation_error: None,
        });
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{FAKE_AGENT, Message};

    fn sample_host(state: &str, online: bool, stop_reason: Option<&str>) -> HostItem {
        serde_json::from_value(serde_json::json!({
            "id": "peer-1",
            "name": "Build Box",
            "platform": "linux",
            "online": online,
            "state": state,
            "stopReason": stop_reason,
        }))
        .expect("valid host fixture")
    }

    fn sample_session(key: &str, project: &str, updated_at: i64, origin: Option<&str>) -> Session {
        let mut s = Session::new(
            project.to_owned(),
            "Work",
            FAKE_AGENT,
            vec![Message::User("hello".into())],
        );
        s.live.bind_test_hierarchy(key, None, false);
        s.host_info.updated_at = Some(updated_at);
        s.live.source.origin = origin.map(str::to_owned);
        s
    }

    #[test]
    fn normalizes_local_self_and_remote_host_scopes() {
        assert_eq!(normalize_host_scope(None, Some("dev-1")), HostScope::Any);
        assert_eq!(
            normalize_host_scope(Some("local"), Some("dev-1")),
            HostScope::Local
        );
        assert_eq!(
            normalize_host_scope(Some("self"), Some("dev-1")),
            HostScope::Local
        );
        assert_eq!(
            normalize_host_scope(Some("dev-1"), Some("dev-1")),
            HostScope::Local
        );
        assert_eq!(
            normalize_host_scope(Some("peer-2"), Some("dev-1")),
            HostScope::Remote("peer-2".into())
        );
    }

    #[test]
    fn manual_navigation_cancels_pending_cold_start_deep_link_unless_guarded() {
        let now = Instant::now();
        let mut state = State {
            pending_nav: Some(PendingNavigation {
                target: NavigationTarget::Session {
                    session_id: "sess-1".into(),
                    host_id: None,
                },
                started_at: now,
                deadline: now + LOCAL_TIMEOUT,
                requested_hosts: false,
                extended_for_remote: false,
            }),
            pending_provider: Some(PendingProviderImport {
                draft: ProviderImportLink {
                    preset_id: Some("deepseek".into()),
                    ..Default::default()
                },
                deadline: now + LOCAL_TIMEOUT,
            }),
            polling: true,
            automatic_navigation_depth: 0,
        };

        // Nested automatic navigation leaves both pending items intact.
        state.enter_automatic_navigation();
        state.enter_automatic_navigation();
        state.on_manual_navigation(true);
        assert!(state.pending_nav.is_some());
        assert!(state.pending_provider.is_some());
        state.leave_automatic_navigation();
        state.on_manual_navigation(true);
        assert!(state.pending_nav.is_some());
        assert!(state.pending_provider.is_some());
        state.leave_automatic_navigation();

        // Manual navigation to Settings › Providers cancels nav but keeps provider import.
        state.on_manual_navigation(false);
        assert!(state.pending_nav.is_none());
        assert!(state.pending_provider.is_some());

        // Leaving Settings › Providers cancels pending provider import too.
        state.on_manual_navigation(true);
        assert!(state.pending_provider.is_none());
        assert!(!state.has_pending());
    }

    #[test]
    fn classifies_remote_host_wait_ready_offline_and_removed() {
        assert_eq!(classify_remote_host(None), RemoteHostDecision::Unavailable);
        assert_eq!(
            classify_remote_host(Some(&sample_host("stopped", false, Some("removed")))),
            RemoteHostDecision::Unavailable
        );
        assert_eq!(
            classify_remote_host(Some(&sample_host("connecting", false, None))),
            RemoteHostDecision::Wait
        );
        assert_eq!(
            classify_remote_host(Some(&sample_host("offline", false, None))),
            RemoteHostDecision::Offline
        );
        assert_eq!(
            classify_remote_host(Some(&sample_host("online", true, None))),
            RemoteHostDecision::Ready
        );
    }

    #[test]
    fn picks_most_recent_active_project_session_across_folders_excluding_bots_and_subagents() {
        let mut archived = sample_session("s-arch", "/srv/app", 9_000, None);
        archived.archived = true;
        let subagent = sample_session("s-sub", "/srv/app", 8_000, Some("subagent"));
        let bot_main = sample_session("s-bot", "/srv/app", 7_000, Some("bot_main"));
        let primary_older = sample_session("s-old", "/srv/app", 2_000, Some("user"));
        let added_folder_newer = sample_session("s-new", "/srv/app-ui", 5_000, None);
        let unrelated = sample_session("s-other", "/srv/other", 10_000, None);

        let sessions = vec![
            archived,
            subagent,
            bot_main,
            primary_older,
            added_folder_newer,
            unrelated,
        ];
        let folders = vec!["/srv/app-ui".to_owned()];

        assert_eq!(
            pick_project_navigation_session_index(&sessions, "/srv/app", &folders),
            Some(4)
        );
        assert_eq!(
            pick_project_navigation_session_index(&sessions, "/srv/empty", &[]),
            None
        );
    }
}
