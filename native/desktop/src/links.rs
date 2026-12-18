//! External navigation from chat and the board. The preview has no site icon
//! service, so visits and explicit site preferences live in this window.
mod browser;
mod dialog;
mod local;

pub(crate) use local::is_explicit_code_file_path;

use std::collections::VecDeque;

use gpui::{AnyElement, ClipboardItem, Context, FocusHandle, KeyDownEvent, Window};
use url::{Host, Url};

use crate::Workbench;

const MAX_SITES: usize = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    Copy,
    Remember,
    Cancel,
    Open,
}

struct Prompt {
    session: usize,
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
    fn parse(raw: &str, session: usize) -> Option<Self> {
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
        Some(Self {
            session,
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

    fn cycle(&mut self, reverse: bool) {
        let order: &[Choice] = if self.can_remember {
            &[Choice::Copy, Choice::Remember, Choice::Cancel, Choice::Open]
        } else {
            &[Choice::Copy, Choice::Cancel, Choice::Open]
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
    previous: Option<FocusHandle>,
    visited: VecDeque<String>,
    remembered: VecDeque<String>,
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
    pub(crate) fn cancel_selected(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|p| p.selected == Choice::Cancel)
    }

    pub(crate) fn showing(&self) -> bool {
        self.pending.is_some()
    }

    fn confirm(&self, prompt: &mut Prompt, confirm_first: bool) -> bool {
        prompt.first_visit = !self.visited.contains(&prompt.host);
        prompt.userinfo
            || (confirm_first && prompt.first_visit && !self.remembered.contains(&prompt.domain))
    }

    fn launch(&mut self, prompt: &Prompt, cx: &gpui::App) {
        self.opened(prompt);
        #[cfg(feature = "visual-tests")]
        if let Some(requests) = &mut self.intercepted {
            requests.push(prompt.address.as_str().to_owned());
            return;
        }
        cx.open_url(prompt.address.as_str());
    }

    fn opened(&mut self, prompt: &Prompt) {
        fn add(items: &mut VecDeque<String>, key: &str) {
            items.retain(|value| value != key);
            if items.len() == MAX_SITES {
                items.pop_front();
            }
            items.push_back(key.to_owned());
        }
        if !prompt.userinfo {
            add(&mut self.visited, &prompt.host);
            if prompt.remember && prompt.can_remember {
                add(&mut self.remembered, &prompt.domain);
            }
        }
    }
}

impl Workbench {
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
                self.request_link(raw, window, cx);
            }
            local::LinkIntent::Local(target) => {
                self.open_session_local_target(session_ix, &target, window, cx);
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
        let Some(target) = local::parse_explicit_code_file(raw) else {
            return;
        };
        self.open_session_local_target(session_ix, &target, window, cx);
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

    fn open_session_local_target(
        &mut self,
        session_ix: usize,
        target: &local::LocalTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if session_ix != self.active && !self.split.contains(session_ix) {
            return;
        }
        let Some(live) = self.live.as_ref() else {
            self.notice(
                local::reject_message(local::RejectReason::WorkspaceUnavailable, self.theme),
                cx,
            );
            return;
        };
        if !self.services_ready() {
            self.notice(
                local::reject_message(local::RejectReason::WorkspaceUnavailable, self.theme),
                cx,
            );
            return;
        }
        let Some(session) = self.sessions.get(session_ix) else {
            return;
        };
        if session.archived
            || !session.session_available()
            || !session.live.current()
            || session.live.changing()
        {
            self.notice(
                local::reject_message(local::RejectReason::WorkspaceUnavailable, self.theme),
                cx,
            );
            return;
        }
        let project_authorized = live
            .projects
            .iter()
            .any(|project| project.path == session.project && !project.missing);
        let Some(workspace) = session
            .workspace_folder()
            .filter(|_| project_authorized)
            .map(str::to_owned)
        else {
            self.notice(
                local::reject_message(local::RejectReason::WorkspaceUnavailable, self.theme),
                cx,
            );
            return;
        };

        let resolved = match local::resolve_in_workspace(target, &workspace) {
            Ok(resolved) => resolved,
            Err(reason) => {
                self.notice(local::reject_message(reason, self.theme), cx);
                return;
            }
        };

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

        let opened = match resolved.line {
            Some(line) => {
                self.open_live_file_at_line(&resolved.relative_path, line, true, window, cx)
            }
            None => self.open_live_file(&resolved.relative_path, true, cx),
        };
        if !opened {
            self.notice(
                local::reject_message(local::RejectReason::WorkspaceUnavailable, self.theme),
                cx,
            );
        }
    }

    pub(crate) fn request_link(&mut self, raw: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.links.showing() || self.overlay.is_some() {
            return;
        }
        let Some(mut prompt) = Prompt::parse(raw, self.active) else {
            self.notice(
                self.theme.tr(
                    "Only web addresses can open in the system browser.",
                    "仅支持在系统浏览器中打开网页地址。",
                ),
                cx,
            );
            return;
        };
        if !self
            .links
            .confirm(&mut prompt, self.settings.browser_confirm_links)
        {
            self.links.launch(&prompt, cx);
            return;
        }
        if !self.links.browser_requested {
            self.links.browser_requested = true;
            let handler = cx.background_executor().spawn(async { browser::read() });
            cx.spawn(async move |view, cx| {
                let browser = handler.await;
                let _ = view.update(cx, |app, cx| {
                    app.links.browser = browser;
                    if app.links.showing() {
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        self.links.previous = window.focused(cx);
        self.links.pending = Some(prompt);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn link_choice(&mut self, choice: Choice, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.links.pending.as_mut() else {
            return;
        };
        match choice {
            Choice::Copy => {
                cx.write_to_clipboard(ClipboardItem::new_string(
                    prompt.address.as_str().to_owned(),
                ));
                prompt.copied = true;
                prompt.selected = choice;
            }
            Choice::Remember => {
                if prompt.can_remember {
                    prompt.remember = !prompt.remember;
                    prompt.selected = choice;
                }
            }
            Choice::Cancel | Choice::Open => {
                let Some(prompt) = self.links.pending.take() else {
                    return;
                };
                if let Some(previous) = self.links.previous.take() {
                    window.focus(&previous, cx);
                }
                if choice == Choice::Open && prompt.session == self.active {
                    self.links.launch(&prompt, cx);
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
        let Some(prompt) = self.links.pending.as_mut() else {
            return false;
        };
        let key = &event.keystroke;
        window.prevent_default();
        cx.stop_propagation();
        if key.key == "tab" {
            prompt.cycle(key.modifiers.shift);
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
        let mut first = Prompt::parse("https://docs.example.org/", 0).unwrap();
        assert!(links.confirm(&mut first, true));
        assert!(!links.confirm(&mut first, false));
        links.opened(&first);
        assert!(!links.confirm(&mut first, true));
        let mut other = Prompt::parse("https://docs.example.org:4000/", 0).unwrap();
        assert!(links.confirm(&mut other, true));
        other.remember = true;
        links.opened(&other);
        let mut sub = Prompt::parse("https://www.example.org/", 0).unwrap();
        assert!(!links.confirm(&mut sub, true));
        let mut separate = Prompt::parse("https://example.org.invalid/", 0).unwrap();
        assert!(links.confirm(&mut separate, true));
        assert!(Prompt::parse("file:///notes", 0).is_none());
        assert!(Prompt::parse("data:text/plain,untrusted", 0).is_none());
        assert!(Prompt::parse("relative.md", 0).is_none());
    }

    #[test]
    fn userinfo_always_opens_on_cancel_and_cannot_be_remembered() {
        let mut links = Links::default();
        let mut p = Prompt::parse("https://display.invalid@actual.example.org/help", 0).unwrap();
        assert_eq!(p.domain, "example.org");
        assert_eq!(p.selected, Choice::Cancel);
        assert!(p.userinfo && !p.can_remember);
        assert!(links.confirm(&mut p, false));
        p.cycle(true);
        assert_eq!(p.selected, Choice::Copy);
        p.cycle(false);
        assert_eq!(p.selected, Choice::Cancel);
        p.remember = true;
        links.opened(&p);
        assert!(links.visited.is_empty() && links.remembered.is_empty());
    }
}
