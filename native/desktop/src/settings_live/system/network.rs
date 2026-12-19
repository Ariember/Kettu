use crate::{
    Workbench,
    settings::{ProxyMode, Settings},
};
use gpui::{AppContext as _, Context, Entity, Focusable, Subscription, Window};
use gpui_component::input::{InputEvent, InputState};
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

#[derive(Clone, Debug, Deserialize, Default, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "camelCase")]
pub(crate) enum Proxy {
    #[default]
    Environment,
    Follow,
    Direct,
    Custom {
        url: String,
        #[serde(rename = "noProxy")]
        no_proxy: String,
        authenticated: bool,
        #[serde(default, rename = "applyToBrowser")]
        apply_to_browser: bool,
    },
}

impl Proxy {
    pub(crate) fn mode(&self) -> ProxyMode {
        match self {
            Self::Custom { .. } => ProxyMode::Custom,
            Self::Direct => ProxyMode::Direct,
            Self::Environment | Self::Follow => ProxyMode::System,
        }
    }

    pub(crate) fn values(&self) -> (&str, &str, bool) {
        match self {
            Self::Custom {
                url,
                no_proxy,
                authenticated,
                ..
            } => (url, no_proxy, *authenticated),
            _ => ("", "", false),
        }
    }

    pub(crate) fn endpoint(&self) -> &str {
        self.values().0
    }

    pub(crate) fn apply_to_browser(&self) -> bool {
        matches!(
            self,
            Self::Custom {
                apply_to_browser: true,
                ..
            }
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Scope {
    Global,
    Browser,
}

impl Scope {
    pub(crate) const ALL: [Scope; 2] = [Self::Global, Self::Browser];

    fn action(self, write: bool) -> &'static str {
        match (self, write) {
            (Self::Global, false) => "networkProxy",
            (Self::Global, true) => "setNetworkProxy",
            (Self::Browser, false) => "browserProxy",
            (Self::Browser, true) => "setBrowserProxy",
        }
    }

    fn default_proxy(self) -> Proxy {
        match self {
            Self::Global => Proxy::Environment,
            Self::Browser => Proxy::Follow,
        }
    }

    fn accepts(self, proxy: &Proxy) -> bool {
        match self {
            Self::Browser => !matches!(proxy, Proxy::Environment) && !proxy.apply_to_browser(),
            Self::Global => !matches!(proxy, Proxy::Follow | Proxy::Direct),
        }
    }
}

#[derive(Default)]
pub(crate) struct Editor {
    pub(crate) url: Option<Entity<InputState>>,
    pub(crate) bypass: Option<Entity<InputState>>,
    subscriptions: Vec<Subscription>,
    pub(crate) mode: Option<ProxyMode>,
    pub(crate) apply_to_browser: Option<bool>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum NetworkIssue {
    Invalid,
    SocksCredentials,
    Failed,
    Unprotected,
}

#[derive(Default)]
pub(crate) struct Network {
    pub(crate) saved: Option<Proxy>,
    pub(crate) pending: Option<u32>,
    pub(crate) issue: Option<NetworkIssue>,
}

impl Network {
    pub(crate) fn authenticated(&self) -> bool {
        self.saved.as_ref().is_some_and(|p| p.values().2)
    }
}

pub(crate) fn endpoint(raw: &str) -> Result<Url, NetworkIssue> {
    let parsed = Url::parse(raw).map_err(|_| NetworkIssue::Invalid)?;
    if parsed.scheme().starts_with("socks")
        && (!parsed.username().is_empty() || parsed.password().is_some())
    {
        return Err(NetworkIssue::SocksCredentials);
    }
    if raw.len() > 4096
        || raw.contains(char::is_whitespace)
        || raw.contains(char::is_control)
        || raw.contains('\\')
        || !raw.contains("://")
        || parsed.host_str().is_none_or(str::is_empty)
        || !matches!(
            parsed.scheme(),
            "http" | "https" | "socks" | "socks4" | "socks5"
        )
        || !matches!(parsed.path(), "" | "/")
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(NetworkIssue::Invalid);
    }
    Ok(parsed)
}

fn public_proxy(data: &Value) -> Option<Proxy> {
    let response: Proxy = serde_json::from_value(data.clone()).ok()?;
    if let Proxy::Custom { url, no_proxy, .. } = &response {
        let parsed = endpoint(url).ok()?;
        if !parsed.username().is_empty()
            || parsed.password().is_some()
            || url.contains('@')
            || !valid_bypass(no_proxy)
        {
            return None;
        }
    }
    Some(response)
}

pub(crate) fn valid_bypass(text: &str) -> bool {
    text.len() <= 4096
        && text
            .chars()
            .all(|ch| ch.is_alphanumeric() || "*._,[]: /%-".contains(ch))
}

impl Settings {
    pub(crate) fn clear_network_inputs(&mut self) {
        self.proxy_editors = Default::default();
    }
}

impl Workbench {
    pub(crate) fn load_network_preference(&mut self, cx: &mut Context<Self>) {
        if self.is_remote_workspace() {
            return;
        }
        for scope in Scope::ALL {
            let target = scope as usize;
            let network = &self.live_settings.system.network[target];
            if network.pending.is_some() || network.saved.is_some() || network.issue.is_some() {
                continue;
            }
            if self.live.is_none() {
                self.install_network_preference(scope, scope.default_proxy());
            } else {
                self.request_network_preference(scope, json!({"action":scope.action(false)}), cx);
            }
        }
    }

    fn install_network_preference(&mut self, scope: Scope, value: Proxy) {
        let target = scope as usize;
        self.settings.proxy_editors[target] = Editor::default();
        let net = &mut self.live_settings.system.network[target];
        net.saved = Some(value);
        net.issue = None;
    }

    fn request_network_preference(&mut self, scope: Scope, payload: Value, cx: &mut Context<Self>) {
        if self.is_remote_workspace() {
            return;
        }
        let target = scope as usize;
        let token = self.send_service("settings", self.active, payload, cx);
        let network = &mut self.live_settings.system.network[target];
        network.pending = token;
        network.issue = token.is_none().then_some(NetworkIssue::Failed);
        if token.is_none() {
            self.settings.proxy_editors[target] = Editor::default();
        }
        cx.notify();
    }

    pub(super) fn receive_network_preference(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(scope) = Scope::ALL.into_iter().find(|scope| {
            self.live_settings.system.network[*scope as usize].pending == Some(token)
        }) else {
            return false;
        };
        let target = scope as usize;
        let network = &mut self.live_settings.system.network[target];
        network.pending = None;
        if let Some(value) = result
            .as_ref()
            .ok()
            .and_then(public_proxy)
            .filter(|value| scope.accepts(value))
        {
            self.install_network_preference(scope, value);
        } else {
            network.issue = Some(match result.as_ref().err().map(String::as_str) {
                Some("operation_restricted") => NetworkIssue::Unprotected,
                Some("invalid_request") => NetworkIssue::Invalid,
                _ => NetworkIssue::Failed,
            });
            self.settings.proxy_editors[target] = Editor::default();
            self.notice(
                self.theme.tr(
                    "Could not save or load the proxy settings.",
                    "无法保存或加载代理设置。",
                ),
                cx,
            );
        }
        cx.notify();
        true
    }

    pub(crate) fn choose_network_mode(
        &mut self,
        scope: Scope,
        mode: ProxyMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = scope as usize;
        let network = &mut self.live_settings.system.network[target];
        if network.pending.is_some() || (scope == Scope::Global && mode == ProxyMode::Direct) {
            return;
        }
        let Some(saved) = &network.saved else { return };
        let old = saved.mode();
        network.issue = None;
        if self.is_remote_workspace() {
            return;
        }
        if mode == ProxyMode::Custom {
            self.settings.proxy_editors[target].mode = Some(mode);
            self.ensure_network_inputs(window, cx);
            if let Some(input) = &self.settings.proxy_editors[target].url {
                input.read(cx).focus_handle(cx).focus(window, cx);
            }
        } else {
            self.settings.proxy_editors[target] = Editor::default();
            if old != mode {
                let next = if mode == ProxyMode::Direct {
                    Proxy::Direct
                } else {
                    scope.default_proxy()
                };
                if self.live.is_none() {
                    self.install_network_preference(scope, next);
                } else {
                    self.settings.proxy_editors[target].mode = Some(mode);
                    let alias = match next {
                        Proxy::Direct => "direct",
                        Proxy::Follow => "follow",
                        _ => "environment",
                    };
                    self.request_network_preference(
                        scope,
                        json!({"action":scope.action(true),"mode":alias}),
                        cx,
                    );
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn set_apply_to_browser(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let target = Scope::Global as usize;
        if self.live_settings.system.network[target].pending.is_some() || self.is_remote_workspace()
        {
            return;
        }
        self.settings.proxy_editors[target].apply_to_browser = Some(enabled);
        self.save_proxy_inputs(Scope::Global, false, cx);
        cx.notify();
    }

    pub(crate) fn commit_network_inputs(&mut self, cx: &mut Context<Self>) {
        for scope in Scope::ALL {
            self.save_proxy_inputs(scope, false, cx);
        }
        self.settings.clear_network_inputs();
    }

    fn save_proxy_inputs(&mut self, scope: Scope, force: bool, cx: &mut Context<Self>) {
        let target = scope as usize;
        let network = &self.live_settings.system.network[target];
        let editor = &self.settings.proxy_editors[target];
        if network.pending.is_some() || self.is_remote_workspace() {
            return;
        }
        let (Some(url), Some(bypass), Some(saved)) = (&editor.url, &editor.bypass, &network.saved)
        else {
            return;
        };
        if url.read(cx).is_composing() || bypass.read(cx).is_composing() {
            return;
        }
        let value = url.read(cx).value();
        let address = value.trim();
        let text = bypass.read(cx).value();
        let no_proxy = text.trim();
        let (before, old_bypass, protected) = saved.values();
        let apply = editor.apply_to_browser.unwrap_or(saved.apply_to_browser());
        if (!force && address.is_empty() && before.is_empty())
            || (address == before
                && no_proxy == old_bypass
                && apply == saved.apply_to_browser()
                && !address.is_empty())
        {
            return;
        }
        let parsed = match endpoint(address) {
            Ok(u) if valid_bypass(no_proxy) => u,
            other => {
                self.live_settings.system.network[target].issue =
                    Some(other.err().unwrap_or(NetworkIssue::Invalid));
                cx.notify();
                return;
            }
        };
        let preserve = address == before && protected;
        if self.live.is_none() {
            let authenticated =
                preserve || !parsed.username().is_empty() || parsed.password().is_some();
            let origin = &parsed[url::Position::BeforeHost..url::Position::AfterPort];
            self.install_network_preference(
                scope,
                Proxy::Custom {
                    url: format!("{}://{origin}", parsed.scheme()),
                    no_proxy: no_proxy.to_owned(),
                    authenticated,
                    apply_to_browser: apply,
                },
            );
        } else {
            let mut payload = json!({"action":scope.action(true),"mode":"custom","url":address,"noProxy":no_proxy});
            if preserve {
                payload["keepUrl"] = json!(true);
            }
            if scope == Scope::Global {
                payload["applyToBrowser"] = json!(apply);
            }
            self.request_network_preference(scope, payload, cx);
        }
        cx.notify();
    }

    pub(crate) fn ensure_network_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for scope in Scope::ALL {
            let target = scope as usize;
            let Some(saved) = self.live_settings.system.network[target].saved.as_ref() else {
                continue;
            };
            let editor = &mut self.settings.proxy_editors[target];
            if editor.url.is_some() || editor.mode.unwrap_or(saved.mode()) != ProxyMode::Custom {
                continue;
            }
            let (url, bypass, _) = saved.values();
            let example = if scope == Scope::Browser {
                "http://127.0.0.1:8899"
            } else {
                "http://proxy.example.com:8080"
            };
            for (is_url, value, placeholder) in [
                (true, url.to_owned(), example),
                (false, bypass.to_owned(), "localhost, 127.0.0.1, .internal"),
            ] {
                let field = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(placeholder)
                        .default_value(value)
                        .validate(|val, _| val.len() <= 4096)
                });
                editor.subscriptions.push(cx.subscribe_in(
                    &field,
                    window,
                    move |this, input, event: &InputEvent, window, cx| {
                        let state = input.read(cx);
                        if state.is_composing() {
                            return;
                        }
                        match event {
                            InputEvent::Change => {
                                let issue = if is_url {
                                    let value = state.value();
                                    let mask = value.contains('@');
                                    input
                                        .update(cx, |state, cx| state.set_masked(mask, window, cx));
                                    endpoint(value.trim())
                                        .err()
                                        .filter(|i| *i == NetworkIssue::SocksCredentials)
                                } else {
                                    None
                                };
                                this.live_settings.system.network[target].issue = issue;
                                cx.notify();
                            }
                            InputEvent::Blur | InputEvent::PressEnter { .. } => {
                                this.save_proxy_inputs(
                                    scope,
                                    matches!(event, InputEvent::PressEnter { .. }),
                                    cx,
                                );
                            }
                            _ => {}
                        }
                    },
                ));
                if is_url {
                    editor.url = Some(field);
                } else {
                    editor.bypass = Some(field);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authenticated_socks_is_not_a_generic_bad_url() {
        assert_eq!(
            endpoint("socks5://a:b@localhost:1080").err(),
            Some(NetworkIssue::SocksCredentials)
        );
        assert!(endpoint("socks://[::1]:1080").is_ok());
        assert!(endpoint("http://localhost:8080?token=test").is_err());
        assert!(valid_bypass(
            "localhost, 127.0.0.1, [::1], .internal, 10.0.0.0/8"
        ));
        assert!(!valid_bypass("user:pass@host"));
    }

    #[test]
    fn rejects_service_replies_that_would_restore_private_data() {
        for value in ["http://a:b@host", "http://host/path", "http://host/#auth"] {
            assert!(
                public_proxy(
                    &json!({"mode":"custom","url":value,"noProxy":"","authenticated":true})
                )
                .is_none()
            );
        }
        assert_eq!(
            public_proxy(&json!({"mode":"environment"})),
            Some(Proxy::Environment)
        );
        let reply = public_proxy(&json!({"mode":"custom","url":"https://host","noProxy":"localhost","authenticated":true})).unwrap();
        assert_eq!(reply.values(), ("https://host", "localhost", true));
    }
}
