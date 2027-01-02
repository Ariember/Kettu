//! External navigation from chat and the board. First-visit markers are kept
//! in the local profile separately from the user's explicit site choices.
pub(crate) mod autolink;
mod browser;
mod dialog;
pub(crate) mod local;
mod menu;
pub(crate) mod preview;
mod visits;

pub(crate) use visits::VisitRequests;

pub(crate) use local::is_explicit_code_file_path;
pub(crate) use menu::FileLinkAction;

use gpui::{AnyElement, ClipboardItem, Context, FocusHandle, KeyDownEvent, Window};
use url::{Host, Url};

use crate::Workbench;

const MAX_SITES: usize = 500;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Engine {
    #[default]
    Builtin,
    Extension,
    Autoconnect,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum IdleDetach {
    Immediate,
    #[default]
    #[serde(rename = "60s")]
    Minute,
    #[serde(rename = "5m")]
    FiveMinutes,
    Manual,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BrowserPrefs {
    pub(crate) default_engine: Engine,
    pub(crate) isolate_tabs: bool,
    #[serde(default = "default_auto_close_tabs")]
    pub(crate) auto_close_tabs: bool,
    pub(crate) idle_detach: IdleDetach,
}

// Older host snapshots predate the option and always close temporary tabs.
fn default_auto_close_tabs() -> bool {
    true
}

impl Default for BrowserPrefs {
    fn default() -> Self {
        Self {
            default_engine: Engine::Builtin,
            isolate_tabs: true,
            auto_close_tabs: default_auto_close_tabs(),
            idle_detach: IdleDetach::Minute,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum OpenLinksIn {
    #[default]
    Browser,
    Session,
    Ask,
}

impl OpenLinksIn {
    // Keep imported preferences intact. A session destination needs explicit
    // confirmation before handing its link to a different browser.
    pub(crate) fn desktop_destination(self) -> Self {
        match self {
            Self::Session => Self::Ask,
            other => other,
        }
    }
}

/// The host validates site keys and destinations against shared/settings.ts.
/// Use an insertion-ordered map so the oldest choice is evicted first.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub(crate) struct RememberedSites(serde_json::Map<String, serde_json::Value>);

impl RememberedSites {
    pub(crate) fn entries(&self) -> impl Iterator<Item = (&str, bool)> {
        self.0
            .iter()
            .map(|(key, value)| (key.as_str(), value == "session"))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn contains(&self, site: &str) -> bool {
        self.0.contains_key(site)
    }

    pub(crate) fn remove(&mut self, site: &str) -> bool {
        self.0.shift_remove(site).is_some()
    }

    fn remember(&mut self, site: &str) {
        self.remove(site);
        if self.0.len() == MAX_SITES
            && let Some(oldest) = self.0.keys().next().cloned()
        {
            self.remove(&oldest);
        }
        self.0.insert(site.to_owned(), "browser".into());
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    Copy,
    Preview,
    Remember,
    Cancel,
    Open,
}

pub(crate) struct Prompt {
    pub(crate) session: usize,
    pub(crate) from_thread: bool,
    in_session_browser: bool,
    pub(crate) preview_url: Option<String>,
    address: Url,
    host: String,
    prefix: String,
    domain: String,
    port: String,
    rest: String,
    userinfo: bool,
    first_visit: bool,
    can_remember: bool,
    remember: bool,
    copied: bool,
    selected: Choice,
}

impl Prompt {
    #[cfg(test)]
    fn parse(raw: &str, session: usize) -> Option<Self> {
        Self::parse_for_source(raw, session, false)
    }

    fn parse_for_source(raw: &str, session: usize, from_thread: bool) -> Option<Self> {
        let address = Url::parse(raw).ok()?;
        if !matches!(address.scheme(), "http" | "https") {
            return None;
        }

        let hostname = address.host_str()?;
        let domain = match address.host()? {
            Host::Domain(name) if !name.ends_with('.') => psl::domain_str(name).unwrap_or(name),
            _ => hostname,
        };
        let prefix = hostname.strip_suffix(domain)?.to_owned();
        let port = address
            .port()
            .map(|port| format!(":{port}"))
            .unwrap_or_default();
        let host = format!("{hostname}{port}");
        let userinfo = !address.username().is_empty() || address.password().is_some();
        // Use the same site keys as shared/settings.ts. Private suffixes
        // (e.g. github.io) separate independent hosted apps.
        let can_remember = !userinfo
            && domain.len() <= 253
            && (matches!(address.host(), Some(Host::Ipv6(_)))
                || domain.split('.').all(|label| {
                    !label.is_empty()
                        && label
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                }));
        // A query or fragment can contain a one-time token. Keep the full
        // address out of status messages, the preview and diagnostic logs.
        let mut rest = address.path().to_owned();
        if address.query().is_some() {
            rest.push_str("?…");
        }
        if address.fragment().is_some() {
            rest.push_str("#…");
        }
        let preview_url = if from_thread && !userinfo {
            preview::previewable_url(&address, raw)
        } else {
            None
        };
        Some(Self {
            session,
            from_thread,
            in_session_browser: false,
            preview_url,
            prefix,
            domain: domain.to_owned(),
            port,
            rest,
            host,
            userinfo,
            first_visit: true,
            can_remember,
            remember: false,
            copied: false,
            selected: if userinfo {
                Choice::Cancel
            } else {
                Choice::Open
            },
            address,
        })
    }

    fn cycle(&mut self, reverse: bool, can_preview: bool) {
        let order: &[Choice] = match (can_preview, self.can_remember) {
            (true, true) => &[
                Choice::Copy,
                Choice::Preview,
                Choice::Remember,
                Choice::Cancel,
                Choice::Open,
            ],
            (true, false) => &[Choice::Copy, Choice::Preview, Choice::Cancel, Choice::Open],
            (false, true) => &[Choice::Copy, Choice::Remember, Choice::Cancel, Choice::Open],
            (false, false) => &[Choice::Copy, Choice::Cancel, Choice::Open],
        };
        let current = order
            .iter()
            .position(|&item| self.selected == item)
            .unwrap_or(0);
        self.selected = order[(current + if reverse { order.len() - 1 } else { 1 }) % order.len()];
    }
}

#[derive(Default)]
pub(crate) struct Links {
    pending: Option<Prompt>,
    menu: Option<menu::Menu>,
    previous: Option<FocusHandle>,
    visited: visits::Visits,
    browser: Option<browser::Browser>,
    browser_requested: bool,
    #[cfg(feature = "visual-tests")]
    pub(crate) intercepted: Option<Vec<String>>,
}

impl Links {
    #[cfg(feature = "visual-tests")]
    pub(crate) fn reviewing(&self, domain: &str, remember: bool) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|p| p.domain == domain && p.remember == remember)
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn capture_visit(&mut self) {
        let prompt = Prompt::parse_for_source("https://first-visit.invalid/", 0, true)
            .expect("synthetic site");
        self.visited.opened(&prompt);
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn has_capture_visit(&self) -> bool {
        self.visited.contains("first-visit.invalid")
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn cancel_selected(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|p| p.selected == Choice::Cancel)
    }

    pub(crate) fn showing(&self) -> bool {
        self.pending.is_some() || self.menu.is_some()
    }

    pub(crate) fn pending_ref(&self) -> Option<&Prompt> {
        self.pending.as_ref()
    }

    pub(crate) fn pending_preview_target(&self) -> Option<(usize, &str)> {
        let prompt = self.pending.as_ref()?;
        let url = prompt.preview_url.as_deref()?;
        Some((prompt.session, url))
    }

    fn confirm(
        &self,
        prompt: &mut Prompt,
        confirm_first: bool,
        destination: OpenLinksIn,
        sites: &RememberedSites,
    ) -> bool {
        prompt.first_visit = !self.visited.contains(&prompt.host);
        if prompt.userinfo {
            return true;
        }
        if let Some(saved) = sites.0.get(&prompt.domain) {
            // A destination imported from Electron may be the session browser.
            // Never silently send it to a different application.
            let requested = if prompt.in_session_browser {
                "session"
            } else {
                "browser"
            };
            return saved != requested;
        }
        (prompt.from_thread && destination.desktop_destination() == OpenLinksIn::Ask)
            || (confirm_first && prompt.first_visit)
    }

    fn launch(&mut self, prompt: &Prompt, cx: &gpui::App) {
        #[cfg(feature = "visual-tests")]
        if let Some(requests) = &mut self.intercepted {
            requests.push(prompt.address.as_str().to_owned());
            return;
        }
        cx.open_url(prompt.address.as_str());
    }

    fn opened(&mut self, prompt: &Prompt, sites: &mut RememberedSites) -> bool {
        if !prompt.userinfo {
            self.visited.opened(prompt);
            if prompt.remember && prompt.can_remember {
                sites.remember(&prompt.domain);
                return true;
            }
        }
        false
    }

    pub(crate) fn default_browser_name(&self) -> Option<&str> {
        self.browser.as_ref().map(|browser| browser.name.as_str())
    }
}

impl Workbench {
    fn browser_open_label(&self) -> String {
        let name = self
            .links
            .default_browser_name()
            .unwrap_or(self.theme.tr("your default browser", "默认浏览器"));
        if self.theme.zh {
            format!("在 {name} 中打开")
        } else {
            format!("Open in {name}")
        }
    }

    fn default_browser_icon(&self, size: f32) -> AnyElement {
        use gpui::{IntoElement as _, Styled as _, px};
        match self.links.browser.as_ref().and_then(|b| b.icon.clone()) {
            Some(image) => gpui::img(image)
                .size(px(size))
                .flex_shrink_0()
                .into_any_element(),
            None => crate::ui::icon("LinkSquare02Icon", size, self.theme.c("text-secondary"))
                .into_any_element(),
        }
    }

    fn launch_link(&mut self, prompt: &Prompt, cx: &mut Context<Self>) {
        if prompt.in_session_browser {
            #[cfg(windows)]
            if !self.open_builtin_link(prompt.address.as_str(), cx) {
                return;
            }
            #[cfg(not(windows))]
            return;
        } else {
            self.links.launch(prompt, cx);
        }
        if self.links.opened(prompt, &mut self.settings.browser_sites) && self.live.is_some() {
            self.sync_live_settings(cx);
        }
        self.save_site_visit(prompt, cx);
    }

    pub(crate) fn load_default_browser(&mut self, cx: &mut Context<Self>) {
        if self.links.browser_requested {
            return;
        }
        self.links.browser_requested = true;
        let handler = cx.background_executor().spawn(async { browser::read() });
        cx.spawn(async move |view, cx| {
            let browser = handler.await;
            let _ = view.update(cx, |app, cx| {
                app.links.browser = browser;
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn request_thread_link(
        &mut self,
        session_ix: usize,
        raw: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.links.showing() || self.overlay.is_some() {
            return;
        }
        match local::classify_link(raw) {
            local::LinkIntent::Web => {
                if !self.focus_link_session(session_ix, window, cx) {
                    return;
                }
                self.request_link_with_source(raw, true, window, cx);
            }
            local::LinkIntent::Local(_) => {
                self.open_session_local_target(session_ix, raw, window, cx);
            }
            local::LinkIntent::Rejected(local::RejectReason::OutsideWorkspace)
                if local::parse_outside_target(raw).is_some() =>
            {
                self.open_session_local_target(session_ix, raw, window, cx);
            }
            local::LinkIntent::Rejected(reason) => {
                self.notice(local::reject_message(reason, self.theme), cx);
            }
        }
    }

    pub(crate) fn request_code_file_link(
        &mut self,
        session_ix: usize,
        raw: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.links.showing() || self.overlay.is_some() {
            return;
        }
        if local::parse_explicit_code_file(raw).is_none() {
            return;
        }
        self.open_session_local_target(session_ix, raw, window, cx);
    }

    fn focus_link_session(
        &mut self,
        session_ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if session_ix != self.active && !self.split.contains(session_ix) {
            return false;
        }
        let Some(session) = self.sessions.get(session_ix) else {
            return false;
        };
        if session.archived || !session.session_available() {
            return false;
        }
        if session_ix != self.active {
            self.focus_split(session_ix, window, cx);
        }
        self.active == session_ix
    }

    fn link_workspace(&self, session_ix: usize) -> Option<&str> {
        let live = self.live.as_ref()?;
        let session = self.sessions.get(session_ix)?;
        if !self.services_ready()
            || !session.session_available()
            || !session.live.current()
            || session.live.changing()
        {
            return None;
        }
        let project_authorized = live
            .projects
            .iter()
            .any(|project| project.path == session.project && !project.missing);
        session.workspace_folder().filter(|_| project_authorized)
    }

    fn open_session_local_target(
        &mut self,
        session_ix: usize,
        raw: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if session_ix != self.active && !self.split.contains(session_ix) {
            return;
        }
        let Some(workspace) = self.link_workspace(session_ix).map(str::to_owned) else {
            self.notice(
                local::reject_message(local::RejectReason::WorkspaceUnavailable, self.theme),
                cx,
            );
            return;
        };

        let resolution =
            local::resolve_link_scope(raw, &workspace, self.cached_agent_folder(&workspace));
        if let local::LinkResolution::Rejected(reason) = resolution {
            self.notice(local::reject_message(reason, self.theme), cx);
            return;
        }

        if session_ix != self.active {
            self.focus_split(session_ix, window, cx);
            if self.active != session_ix
                || self
                    .sessions
                    .get(session_ix)
                    .and_then(|s| s.workspace_folder())
                    != Some(workspace.as_str())
            {
                self.notice(
                    local::reject_message(local::RejectReason::WorkspaceUnavailable, self.theme),
                    cx,
                );
                return;
            }
        }

        let opened = match resolution {
            local::LinkResolution::InWorkspace(resolved) => match resolved.line {
                Some(line) => {
                    self.open_live_file_at_line(&resolved.relative_path, line, true, window, cx)
                }
                None => self.open_live_file(&resolved.relative_path, true, cx),
            },
            local::LinkResolution::InAgentFolder(agent_file) => {
                self.open_live_agent_file(&agent_file.absolute_path, agent_file.line, cx)
            }
            local::LinkResolution::OutsideCandidate(outside) => {
                self.inspect_outside_path(&outside.path, cx)
            }
            local::LinkResolution::Rejected(_) => false,
        };
        if !opened {
            self.notice(
                local::reject_message(local::RejectReason::WorkspaceUnavailable, self.theme),
                cx,
            );
        }
    }

    pub(crate) fn request_link(&mut self, raw: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.request_link_with_source(raw, false, window, cx);
    }

    fn request_link_with_source(
        &mut self,
        raw: &str,
        from_thread: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.links.showing() || self.overlay.is_some() {
            return;
        }
        let Some(prompt) = Prompt::parse_for_source(raw, self.active, from_thread) else {
            self.notice(
                self.theme.tr(
                    "Only web addresses can open in the system browser.",
                    "仅支持在系统浏览器中打开网页地址。",
                ),
                cx,
            );
            return;
        };
        self.review_link(prompt, window, cx);
    }

    fn review_link(&mut self, mut prompt: Prompt, window: &mut Window, cx: &mut Context<Self>) {
        if !self.links.confirm(
            &mut prompt,
            self.settings.browser_confirm_links,
            self.settings.browser_open_links_in,
            &self.settings.browser_sites,
        ) {
            self.launch_link(&prompt, cx);
            return;
        }
        self.load_default_browser(cx);
        self.live_linkpreview.clear();
        self.links.previous = window.focused(cx);
        self.links.pending = Some(prompt);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn link_choice(&mut self, choice: Choice, window: &mut Window, cx: &mut Context<Self>) {
        let can_preview = self
            .links
            .pending
            .as_ref()
            .is_some_and(|p| self.has_preview_action(p));
        match choice {
            Choice::Copy => {
                let Some(prompt) = self.links.pending.as_mut() else {
                    return;
                };
                cx.write_to_clipboard(ClipboardItem::new_string(
                    prompt.address.as_str().to_owned(),
                ));
                prompt.copied = true;
                prompt.selected = choice;
            }
            Choice::Preview => {
                if !can_preview {
                    return;
                }
                if let Some(prompt) = self.links.pending.as_mut() {
                    prompt.selected = if prompt.userinfo {
                        Choice::Cancel
                    } else {
                        Choice::Open
                    };
                }
                self.request_link_preview(cx);
                return;
            }
            Choice::Remember => {
                let Some(prompt) = self.links.pending.as_mut() else {
                    return;
                };
                if prompt.can_remember {
                    prompt.remember = !prompt.remember;
                    prompt.selected = choice;
                }
            }
            Choice::Cancel | Choice::Open => {
                let Some(prompt) = self.links.pending.take() else {
                    return;
                };
                self.live_linkpreview.clear();
                if let Some(previous) = self.links.previous.take() {
                    window.focus(&previous, cx);
                }
                if choice == Choice::Open && prompt.session == self.active {
                    self.launch_link(&prompt, cx);
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn link_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.links.menu.is_some() {
            self.link_menu_key(event, window, cx);
            return true;
        }
        let can_preview = self
            .links
            .pending
            .as_ref()
            .is_some_and(|p| self.has_preview_action(p));
        let Some(prompt) = self.links.pending.as_mut() else {
            return false;
        };
        let key = &event.keystroke;
        window.prevent_default();
        cx.stop_propagation();
        if key.key == "tab" {
            prompt.cycle(key.modifiers.shift, can_preview);
            cx.notify();
        } else if !event.is_held {
            let action = if key.key == "escape" {
                Some(Choice::Cancel)
            } else if matches!(key.key.as_str(), "enter" | "space")
                && key.modifiers == gpui::Modifiers::default()
            {
                Some(prompt.selected)
            } else if crate::keys::matches_binding(key, "Mod+C") {
                Some(Choice::Copy)
            } else {
                None
            };
            if let Some(choice) = action {
                self.link_choice(choice, window, cx);
            }
        }
        true
    }

    pub(crate) fn link_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(menu) = &self.links.menu {
            return Some(menu.render(self, cx));
        }
        self.links
            .pending
            .as_ref()
            .map(|p| dialog::render(self, p, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_auto_close_defaults_on_for_older_hosts_and_keeps_an_explicit_opt_out() {
        let mut snapshot = serde_json::json!({
            "defaultEngine": "extension", "isolateTabs": true, "idleDetach": "60s"
        });
        let legacy: BrowserPrefs = serde_json::from_value(snapshot.clone()).unwrap();
        assert!(legacy.auto_close_tabs);
        snapshot["autoCloseTabs"] = serde_json::json!(false);
        let opted_out: BrowserPrefs = serde_json::from_value(snapshot.clone()).unwrap();
        assert!(!opted_out.auto_close_tabs);
        assert_eq!(serde_json::to_value(opted_out).unwrap(), snapshot);
    }

    #[test]
    fn confirms_the_registrable_domain_and_keeps_private_hosts_separate() {
        let prompt =
            Prompt::parse("https://www.docs.example.co.uk:8080/path?q=1#section", 0).unwrap();
        assert_eq!(prompt.prefix, "www.docs.");
        assert_eq!(prompt.domain, "example.co.uk");
        assert_eq!(prompt.port, ":8080");
        assert_eq!(prompt.rest, "/path?…#…");
        let private = Prompt::parse("https://manual.project.github.io/", 0).unwrap();
        assert_eq!(private.domain, "project.github.io");
        let ip = Prompt::parse("https://[::1]:8787/", 0).unwrap();
        assert_eq!(ip.domain, "[::1]");
        assert!(ip.prefix.is_empty());
        assert!(ip.can_remember);
        let idn = Prompt::parse("https://例子.测试/", 0).unwrap();
        assert!(idn.domain.starts_with("xn--"));
    }

    #[test]
    fn confirmed_addresses_use_host_and_port_but_explicit_choices_cover_the_site() {
        let mut links = Links::default();
        let mut sites = RememberedSites::default();
        let mut first = Prompt::parse("https://docs.example.org/", 0).unwrap();
        assert!(links.confirm(&mut first, true, OpenLinksIn::Browser, &sites));
        assert!(!links.confirm(&mut first, false, OpenLinksIn::Browser, &sites));
        links.opened(&first, &mut sites);
        assert!(!links.confirm(&mut first, true, OpenLinksIn::Browser, &sites));
        let mut other = Prompt::parse("https://docs.example.org:4000/", 0).unwrap();
        assert!(links.confirm(&mut other, true, OpenLinksIn::Browser, &sites));
        other.remember = true;
        links.opened(&other, &mut sites);
        let mut sub = Prompt::parse("https://www.example.org/", 0).unwrap();
        assert!(!links.confirm(&mut sub, true, OpenLinksIn::Browser, &sites));
        let mut separate = Prompt::parse("https://example.org.invalid/", 0).unwrap();
        assert!(links.confirm(&mut separate, true, OpenLinksIn::Browser, &sites));
        assert!(Prompt::parse("file:///notes", 0).is_none());
        assert!(Prompt::parse("data:text/plain,untrusted", 0).is_none());
        assert!(Prompt::parse("relative.md", 0).is_none());
    }

    #[test]
    fn session_browser_confirms_new_sites_without_changing_the_default_browser() {
        let mut links = Links::default();
        let mut sites = RememberedSites::default();
        let mut prompt = Prompt::parse_for_source("https://docs.example.com/a", 0, true).unwrap();
        prompt.in_session_browser = true;
        prompt.can_remember = false;
        assert!(links.confirm(&mut prompt, true, OpenLinksIn::Browser, &sites));
        assert!(!links.opened(&prompt, &mut sites));
        assert!(sites.is_empty());
        assert!(!links.confirm(&mut prompt, true, OpenLinksIn::Browser, &sites));
        assert!(links.confirm(&mut prompt, false, OpenLinksIn::Ask, &sites));
        sites.remember("example.com");
        assert!(links.confirm(&mut prompt, true, OpenLinksIn::Browser, &sites));
        assert!(!links.opened(&prompt, &mut sites));
        assert_eq!(
            sites.entries().collect::<Vec<_>>(),
            [("example.com", false)]
        );
    }

    #[test]
    fn userinfo_always_opens_on_cancel_and_cannot_be_remembered() {
        let mut links = Links::default();
        let mut sites = RememberedSites::default();
        let mut p = Prompt::parse("https://display.invalid@actual.example.org/help", 0).unwrap();
        assert_eq!(p.domain, "example.org");
        assert_eq!(p.selected, Choice::Cancel);
        assert!(p.userinfo && !p.can_remember);
        assert!(links.confirm(&mut p, false, OpenLinksIn::Browser, &sites));
        p.cycle(true, false);
        assert_eq!(p.selected, Choice::Copy);
        p.cycle(false, false);
        assert_eq!(p.selected, Choice::Cancel);
        p.remember = true;
        links.opened(&p, &mut sites);
        assert!(links.visited.is_empty() && sites.is_empty());
    }

    #[test]
    fn ask_applies_to_visited_replies_and_removal_restores_confirmation() {
        let mut links = Links::default();
        let mut sites = RememberedSites::default();
        let mut reply =
            Prompt::parse_for_source("https://docs.example.com:443/a?secret=abc", 0, true).unwrap();
        links.opened(&reply, &mut sites);
        assert!(links.confirm(&mut reply, false, OpenLinksIn::Ask, &sites));
        assert_eq!(OpenLinksIn::Session.desktop_destination(), OpenLinksIn::Ask);
        assert!(links.confirm(&mut reply, false, OpenLinksIn::Session, &sites));
        reply.remember = true;
        assert!(links.opened(&reply, &mut sites));
        assert!(!links.confirm(&mut reply, true, OpenLinksIn::Ask, &sites));
        let saved = serde_json::to_value(&sites).unwrap();
        assert_eq!(saved, serde_json::json!({ "example.com": "browser" }));
        let mut restored: RememberedSites = serde_json::from_value(saved).unwrap();
        assert!(restored.remove("example.com"));
        links.visited.forget("example.com");
        assert!(links.confirm(&mut reply, true, OpenLinksIn::Browser, &restored));
        let session: RememberedSites =
            serde_json::from_value(serde_json::json!({ "example.com": "session" })).unwrap();
        assert!(links.confirm(&mut reply, false, OpenLinksIn::Browser, &session));
        let mut credential = Prompt::parse("https://user@docs.example.com", 0).unwrap();
        assert!(links.confirm(&mut credential, false, OpenLinksIn::Browser, &sites));
    }

    #[test]
    fn site_limit_evicts_by_visit_order_after_profile_round_trip() {
        let mut sites = RememberedSites::default();
        for i in 0..MAX_SITES {
            sites.remember(&format!("site-{i}.test"));
        }
        sites.remember("site-0.test");
        let mut restored: RememberedSites =
            serde_json::from_value(serde_json::to_value(&sites).unwrap()).unwrap();
        restored.remember("new.test");
        assert_eq!(restored.entries().count(), MAX_SITES);
        assert_eq!(restored.entries().next(), Some(("site-2.test", false)));
        assert_eq!(restored.entries().last(), Some(("new.test", false)));
        assert!(!restored.remove("site-1.test"));
        assert!(restored.remove("site-0.test"));
    }
    #[test]
    fn thread_source_gates_preview_url_and_keyboard_cycle() {
        let non_thread = Prompt::parse("https://docs.rust-lang.org/book/", 0).unwrap();
        assert!(!non_thread.from_thread);
        assert!(non_thread.preview_url.is_none());

        let mut thread_ok =
            Prompt::parse_for_source("https://docs.rust-lang.org/book/", 0, true).unwrap();
        assert!(thread_ok.from_thread);
        assert_eq!(
            thread_ok.preview_url.as_deref(),
            Some("https://docs.rust-lang.org/book/")
        );
        assert_eq!(thread_ok.selected, Choice::Open);
        thread_ok.cycle(false, true);
        assert_eq!(thread_ok.selected, Choice::Copy);
        thread_ok.cycle(false, true);
        assert_eq!(thread_ok.selected, Choice::Preview);
        thread_ok.cycle(false, true);
        assert_eq!(thread_ok.selected, Choice::Remember);

        let thread_query =
            Prompt::parse_for_source("https://docs.rust-lang.org/book/?a=1", 0, true).unwrap();
        assert!(thread_query.preview_url.is_none());

        let thread_userinfo =
            Prompt::parse_for_source("https://user@docs.rust-lang.org/book/", 0, true).unwrap();
        assert!(thread_userinfo.preview_url.is_none());
        assert_eq!(thread_userinfo.selected, Choice::Cancel);
    }
}
