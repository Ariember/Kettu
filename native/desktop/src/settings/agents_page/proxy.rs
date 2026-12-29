//! Keep an agent's private proxy draft local to its own detail page or add
//! dialog. Only the host remembers credentials after a successful save.
use super::*;
use crate::{
    settings::{ProxyMode, controls::segmented_enabled, local::system::proxy_field},
    settings_live::{
        LiveProxyTestOutcome, proxy_error_reason,
        system::network::{NetworkIssue, Proxy, endpoint, valid_bypass},
    },
};
use gpui::{Focusable, Subscription};
use gpui_component::input::InputEvent;
use serde_json::Value;

pub(crate) struct AgentProxyEditor {
    pub(crate) agent_id: Option<String>,
    pub(super) mode: ProxyMode,
    saved: Proxy,
    url: Entity<InputState>,
    bypass: Entity<InputState>,
    _watch: Vec<Subscription>,
    attempted: bool,
    committed: bool,
    edit: u64,
}

// Url::parse normalizes away e.g. "/a/..". Inspect the original suffix as well.
fn has_proxy_suffix(address: &str) -> bool {
    let Some((_, rest)) = address.split_once("://") else {
        return false;
    };
    rest.find(['/', '?', '#', '\\'])
        .is_some_and(|start| &rest[start..] != "/")
}

fn refuses_socks(harness: &str, address: &str) -> bool {
    matches!(harness, "claude-code" | "cursor")
        && address
            .trim_start()
            .get(..5)
            .is_some_and(|s| s.eq_ignore_ascii_case("socks"))
}

fn proxy_change(
    saved: &Proxy,
    mode: ProxyMode,
    address: &str,
    no_proxy: &str,
) -> Result<(Proxy, Value), NetworkIssue> {
    match mode {
        ProxyMode::System => return Ok((Proxy::Follow, json!({"mode":"follow"}))),
        ProxyMode::Direct => return Ok((Proxy::Direct, json!({"mode":"direct"}))),
        ProxyMode::Custom => {}
    }
    let address = address.trim();
    let parsed = endpoint(address)?;
    if parsed.port() == Some(0) || has_proxy_suffix(address) || !valid_bypass(no_proxy) {
        return Err(NetworkIssue::Invalid);
    }
    let address = address.strip_suffix('/').unwrap_or(address);
    let (before, _, protected) = saved.values();
    let preserve = protected && before == address;
    let mut data = json!({"mode":"custom","url":address,"noProxy":no_proxy});
    if preserve {
        data["keepUrl"] = json!(true);
    }
    let origin = &parsed[url::Position::BeforeHost..url::Position::AfterPort];
    let projected = Proxy::Custom {
        url: format!("{}://{origin}", parsed.scheme()),
        no_proxy: no_proxy.to_owned(),
        authenticated: preserve || !parsed.username().is_empty() || parsed.password().is_some(),
        apply_to_browser: false,
    };
    Ok((projected, data))
}

impl AgentProxyEditor {
    pub(crate) fn fields_for_ime(&self) -> [&Entity<InputState>; 2] {
        [&self.url, &self.bypass]
    }

    pub(super) fn draft(&self, cx: &Context<Workbench>) -> Result<(Proxy, Value), NetworkIssue> {
        proxy_change(
            &self.saved,
            self.mode,
            self.url.read(cx).value().trim(),
            self.bypass.read(cx).value().trim(),
        )
    }
    fn selector(&self, this: &Workbench, cx: &mut Context<Workbench>) -> Div {
        let t = this.theme;
        segmented_enabled(
            t,
            "agent-proxy-mode",
            self.mode,
            &[
                (ProxyMode::System, t.setting("agents.proxy.follow")),
                (ProxyMode::Direct, t.setting("agents.proxy.direct")),
                (ProxyMode::Custom, t.setting("agents.proxy.custom")),
            ],
            this.live_settings.agents_action_token.is_none(),
            cx,
            |this, mode, window, cx| {
                let Some(editor) = &mut this.settings.agent_proxy else {
                    return;
                };
                editor.mode = mode;
                editor.attempted = false;
                if mode == ProxyMode::Custom {
                    editor.url.read(cx).focus_handle(cx).focus(window, cx);
                } else if editor.agent_id.is_some() {
                    this.commit_agent_proxy(false, cx);
                }
                cx.notify();
            },
        )
    }
    fn fields(&self, this: &Workbench, cx: &mut Context<Workbench>) -> Div {
        let t = this.theme;
        let add = self.agent_id.is_none();
        let url = this.live_settings.system.network[0]
            .saved
            .as_ref()
            .map_or("", Proxy::endpoint);
        let draft = self.url.read(cx).value();
        let suffix = self.mode == ProxyMode::Custom && has_proxy_suffix(draft.trim());
        let parsed = self.draft(cx);
        let problem = parsed.as_ref().err().copied().filter(|issue| {
            *issue == NetworkIssue::SocksCredentials
                || suffix
                || self.attempted
                || (add && !self.url.read(cx).value().trim().is_empty())
        });
        let mut body = col().gap(px(8.));
        if self.mode == ProxyMode::Custom {
            let narrow = add || this.settings.row_state().narrow;
            let disabled = this.live_settings.agents_action_token.is_some();
            body = body
                .child(proxy_field(
                    t,
                    t.setting("agents.proxy.url"),
                    &self.url,
                    narrow,
                    problem.is_some(),
                    disabled,
                ))
                .child(proxy_field(
                    t,
                    t.setting("agents.proxy.noProxyFor"),
                    &self.bypass,
                    narrow,
                    false,
                    disabled,
                ));
            if let Some(agent_id) = &self.agent_id
                && this.live.is_some()
            {
                let display = parsed.as_ref().map_or("", |(p, _)| p.endpoint());
                let slot_key = format!("agent:{agent_id}");
                let reset_key = format!("{slot_key}:{:?}:{}", self.url.entity_id(), self.edit);
                let test_state = this
                    .live_settings
                    .agents_extra
                    .controls
                    .proxy_test_for(&slot_key, &reset_key);
                let testing = matches!(test_state, Some(LiveProxyTestOutcome::Testing));
                let can_test = parsed.is_ok() && !disabled && !testing;
                let (status_color, status_text): (Hsla, String) = match test_state {
                    Some(LiveProxyTestOutcome::Testing) => (
                        t.c("shell-muted"),
                        t.tr("Testing connection…", "正在测试连接…").to_owned(),
                    ),
                    Some(LiveProxyTestOutcome::Error(msg)) => (t.c("danger"), msg.clone()),
                    Some(LiveProxyTestOutcome::Result(res)) => match res.status.as_str() {
                        "reachable" => {
                            let ep = res.proxy_url.as_deref().unwrap_or(display);
                            let ms = res.latency_ms.unwrap_or(0);
                            (
                                t.c("success"),
                                if t.zh {
                                    format!("代理可达：{ep}（{ms} ms）")
                                } else {
                                    format!("Reachable via {ep} ({ms} ms)")
                                },
                            )
                        }
                        "unreachable" => {
                            let ep = res.proxy_url.as_deref().unwrap_or(display);
                            let reason = proxy_error_reason(res.error_code.as_deref(), t);
                            (
                                t.c("danger"),
                                if t.zh {
                                    format!("代理不可达：{ep}（{reason}）")
                                } else {
                                    format!("Unreachable via {ep} ({reason})")
                                },
                            )
                        }
                        "direct" => (
                            t.c("shell-muted"),
                            t.tr(
                                "Direct connection (no proxy active).",
                                "当前直连（未使用代理）。",
                            )
                            .to_owned(),
                        ),
                        "invalid" => (
                            t.c("danger"),
                            t.setting(match res.issue.as_deref() {
                                Some("socks-credentials") => "agents.proxy.socksCredentials",
                                Some("path-query-fragment") => "agents.proxy.pathQueryFragment",
                                _ => "agents.proxy.invalid",
                            })
                            .to_owned(),
                        ),
                        _ => (
                            t.c("shell-muted"),
                            t.tr("Test proxy reachability.", "测试代理连通性。")
                                .to_owned(),
                        ),
                    },
                    None => (
                        t.c("shell-muted"),
                        t.tr("Test proxy reachability.", "测试代理连通性。")
                            .to_owned(),
                    ),
                };
                let aid_test = agent_id.clone();
                let url_test = parsed.as_ref().ok().and_then(|(_, data)| {
                    (data["keepUrl"] != true)
                        .then(|| data["url"].as_str().map(str::to_owned))
                        .flatten()
                });
                body = body.child(
                    row()
                        .gap(px(8.))
                        .justify_between()
                        .flex_wrap()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(t.ui - 1.))
                                .text_color(status_color)
                                .child(SharedString::from(status_text)),
                        )
                        .child(
                            secondary_btn(
                                t,
                                "btn-agent-proxy-test",
                                if testing {
                                    t.tr("Testing…", "测试中…")
                                } else {
                                    t.tr("Test connection", "测试连接")
                                },
                                None,
                                cx,
                                move |this, _, cx| {
                                    if can_test {
                                        this.test_live_proxy(
                                            slot_key.clone(),
                                            reset_key.clone(),
                                            Some(&aid_test),
                                            url_test.as_deref(),
                                            cx,
                                        );
                                    }
                                },
                            )
                            .when(!can_test, |el| el.opacity(0.5).cursor_default()),
                        ),
                );
            }
        }
        if let Some(agent_id) = &self.agent_id
            && let Some(panel) = this
                .live_settings
                .agents_extra
                .controls
                .panels
                .get(agent_id)
            && panel.proxy_affected
        {
            let outage = if let Some(ep) = panel
                .proxy_health
                .as_ref()
                .and_then(|h| h.proxy_url.as_deref())
            {
                let reason = proxy_error_reason(
                    panel
                        .proxy_health
                        .as_ref()
                        .and_then(|h| h.error_code.as_deref()),
                    t,
                );
                if t.zh {
                    format!("当前代理不可达：{ep}（{reason}）")
                } else {
                    format!("Active proxy unreachable: {ep} ({reason})")
                }
            } else {
                t.tr(
                    "The active proxy for this agent is currently unreachable.",
                    "该智能体当前使用的代理不可达。",
                )
                .to_owned()
            };
            body = body.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("danger"))
                    .child(SharedString::from(outage)),
            );
        }
        let key = match (self.mode, add) {
            (ProxyMode::System, true) if !url.is_empty() => "agents.proxy.addFollowCustomHint",
            (ProxyMode::System, true) => "agents.proxy.addFollowEnvironmentHint",
            (ProxyMode::System, false) if !url.is_empty() => "agents.proxy.followGlobalCustomNote",
            (ProxyMode::System, false) => "agents.proxy.followEnvironmentNote",
            (ProxyMode::Direct, true) => "agents.proxy.addDirectHint",
            (ProxyMode::Direct, false) => "agents.proxy.directNote",
            (ProxyMode::Custom, _) if problem == Some(NetworkIssue::SocksCredentials) => {
                "agents.proxy.socksCredentials"
            }
            (ProxyMode::Custom, _) if suffix => "agents.proxy.pathQueryFragment",
            (ProxyMode::Custom, _) if problem.is_some() => "agents.proxy.invalid",
            (ProxyMode::Custom, true) => "agents.proxy.addCustomHint",
            (ProxyMode::Custom, false) if self.saved.mode() == ProxyMode::Custom => {
                "agents.proxy.customActiveNote"
            }
            (ProxyMode::Custom, false) => "agents.proxy.draftNote",
        };
        let mut text = t.setting(key).replace("{{url}}", url);
        if let Some(agent) = this.live_settings.agents_overview.as_ref().and_then(|all| {
            all.agents
                .iter()
                .find(|a| Some(&a.id) == self.agent_id.as_ref())
        }) {
            let active = match self.mode {
                ProxyMode::System => url,
                ProxyMode::Custom if parsed.is_ok() => draft.as_ref(),
                _ => "",
            };
            if refuses_socks(&agent.harness_id, active) {
                let warning = t
                    .setting("agents.proxy.socksRefused")
                    .replace("{{agent}}", &agent.harness_name);
                body = body.child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("danger"))
                        .child(warning),
                );
                if self.mode == ProxyMode::Custom {
                    text.clear();
                }
            }
        }
        let note = div()
            .text_color(t.c(if problem.is_some() {
                "danger"
            } else {
                "shell-muted"
            }))
            .text_size(px(t.ui - 1.))
            .line_height(px((t.ui - 1.) * 1.45));
        if let Some((prefix, link)) = text.split_once("<link>")
            && let Some((label, suffix)) = link.split_once("</link>")
        {
            return body.child(
                note.flex()
                    .flex_wrap()
                    .child(prefix.to_owned())
                    .child(
                        div()
                            .id("agent-proxy-jump")
                            .focusable()
                            .tab_stop(true)
                            .cursor_pointer()
                            .hover(|el| el.underline())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.settings.open_section(SectionId::Advanced);
                                this.flash_setting("advanced-proxy", cx);
                            }))
                            .child(label.to_owned()),
                    )
                    .child(suffix.to_owned()),
            );
        }
        body.child(note.child(text))
    }

    pub(super) fn detail(
        &self,
        this: &Workbench,
        cx: &mut Context<Workbench>,
    ) -> impl IntoElement + use<> {
        let t = this.theme;
        setting_block_row(
            t,
            ("agent-detail-proxy", this.settings.row_state(), false),
            (
                t.setting("agents.proxy.name"),
                Some(t.setting("agents.proxy.description")),
            ),
            Some(self.selector(this, cx).into_any_element()),
            self.fields(this, cx),
        )
    }

    pub(super) fn add(&self, this: &Workbench, cx: &mut Context<Workbench>) -> Div {
        col()
            .gap(px(8.))
            .child(
                row()
                    .gap(px(8.))
                    .flex_wrap()
                    .justify_between()
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(this.theme.setting("agents.proxy.name")),
                    )
                    .child(self.selector(this, cx)),
            )
            .child(self.fields(this, cx))
    }
}

impl Workbench {
    pub(super) fn ensure_agent_proxy(
        &mut self,
        agent_id: Option<&str>,
        saved: Option<Proxy>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.load_network_preference(cx);
        let saved = saved.unwrap_or(Proxy::Follow);
        let (address, bypass, _) = saved.values();
        if let Some(old) = &mut self.settings.agent_proxy
            && old.agent_id.as_deref() == agent_id
        {
            if saved != old.saved || old.committed {
                // Keep the same entities while moving focus from URL to
                // bypass rules. Accepted credentials are replaced immediately
                // with the redacted endpoint provided by the host.
                old.committed = false;
                old.mode = saved.mode();
                old.attempted = false;
                if old.url.read(cx).value().as_ref() != address {
                    old.url.update(cx, |input, cx| {
                        input.set_masked(false, window, cx);
                        input.set_value(address.to_owned(), window, cx);
                    });
                }
                if old.bypass.read(cx).value().as_ref() != bypass {
                    old.bypass.update(cx, |input, cx| {
                        input.set_value(bypass.to_owned(), window, cx);
                    });
                }
                old.saved = saved;
            }
            return;
        }
        let mut watch = vec![];
        let mut make = |url: bool, value: &str, placeholder: &'static str| {
            let field = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(value.to_owned())
                    .validate(|val, _| val.len() <= 4096)
            });
            watch.push(cx.subscribe_in(
                &field,
                window,
                move |this, input, event: &InputEvent, window, cx| {
                    if input.read(cx).is_composing() {
                        return;
                    }
                    match event {
                        InputEvent::Change => {
                            if url {
                                let mask = input.read(cx).value().contains('@');
                                input.update(cx, |s, cx| s.set_masked(mask, window, cx));
                            }
                            if let Some(editor) = &mut this.settings.agent_proxy {
                                editor.attempted = false;
                                if url {
                                    editor.edit = editor.edit.wrapping_add(1);
                                }
                            }
                            cx.notify();
                        }
                        InputEvent::PressEnter { .. } | InputEvent::Blur => {
                            this.commit_agent_proxy(
                                matches!(event, InputEvent::PressEnter { .. }),
                                cx,
                            );
                        }
                        _ => {}
                    }
                },
            ));
            field
        };
        let url = make(true, address, "http://proxy.example.com:8080");
        let bypass = make(false, bypass, "localhost, 127.0.0.1, .internal");
        self.settings.agent_proxy = Some(AgentProxyEditor {
            agent_id: agent_id.map(str::to_owned),
            mode: saved.mode(),
            saved,
            url,
            bypass,
            _watch: watch,
            attempted: false,
            committed: false,
            edit: 0,
        });
    }

    fn commit_agent_proxy(&mut self, force: bool, cx: &mut Context<Self>) {
        if self.is_remote_workspace() || self.live_settings.agents_action_token.is_some() {
            return;
        }
        let Some(editor) = &mut self.settings.agent_proxy else {
            return;
        };
        if editor.url.read(cx).is_composing() || editor.bypass.read(cx).is_composing() {
            return;
        }
        let Some(id) = editor.agent_id.clone() else {
            return;
        };
        if !force
            && editor.mode == ProxyMode::Custom
            && editor.saved.endpoint().is_empty()
            && editor.url.read(cx).value().trim().is_empty()
        {
            return;
        }
        let Ok((next, data)) = editor.draft(cx) else {
            editor.attempted = true;
            cx.notify();
            return;
        };
        if next == editor.saved
            && (editor.mode != ProxyMode::Custom || !editor.url.read(cx).value().contains('@'))
        {
            if editor.mode == ProxyMode::Custom
                && editor.url.read(cx).value().as_ref() != editor.saved.endpoint()
            {
                editor.committed = true;
                cx.notify();
            }
            return;
        }
        if self.live.is_none() {
            self.live_settings
                .agents_extra
                .preview_proxy
                .insert(id, next);
            editor.committed = true;
        } else {
            self.run_live_agent_action_for(
                "agentProxy",
                Some(id.clone()),
                json!({"action":"agentSetProxy","agentId":id,"proxy":data}),
                cx,
            );
        }
        cx.notify();
    }

    pub(crate) fn accept_agent_proxy(&mut self, target: Option<&str>) {
        if let Some(editor) = &mut self.settings.agent_proxy
            && editor.agent_id.is_some()
            && editor.agent_id.as_deref() == target
        {
            editor.committed = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_auth_is_hidden_and_can_only_be_kept_for_the_same_endpoint() {
        let (saved, _) = proxy_change(
            &Proxy::Follow,
            ProxyMode::Custom,
            "https://name:private@proxy.invalid:8123",
            "localhost",
        )
        .unwrap();
        assert_eq!(
            saved.values(),
            ("https://proxy.invalid:8123", "localhost", true)
        );
        let (_, update) =
            proxy_change(&saved, ProxyMode::Custom, saved.endpoint(), ".internal").unwrap();
        assert_eq!(
            update,
            json!({"mode":"custom","url":"https://proxy.invalid:8123","noProxy":".internal","keepUrl":true})
        );
        let (changed, update) = proxy_change(
            &saved,
            ProxyMode::Custom,
            "https://other.invalid",
            ".internal",
        )
        .unwrap();
        assert!(!changed.values().2 && update.get("keepUrl").is_none());
        for mode in [ProxyMode::Direct, ProxyMode::System] {
            let (_, v) =
                proxy_change(&saved, mode, "https://name:private@proxy.invalid", "").unwrap();
            assert_eq!(v.as_object().unwrap().len(), 1);
        }
    }
    #[test]
    fn normalize_only_a_single_trailing_slash_and_warn_for_incompatible_harnesses() {
        let (_, wire) = proxy_change(
            &Proxy::Follow,
            ProxyMode::Custom,
            " https://proxy.invalid:8080/ ",
            "",
        )
        .unwrap();
        assert_eq!(wire["url"], "https://proxy.invalid:8080");
        assert!(refuses_socks("claude-code", "SOCKS5://localhost"));
        assert!(refuses_socks("cursor", "socks://localhost"));
        assert!(!refuses_socks("codex", "socks5://localhost"));
        assert!(!refuses_socks("cursor", "https://localhost"));
    }
    #[test]
    fn an_invalid_agent_proxy_never_becomes_a_setting() {
        assert_eq!(
            proxy_change(&Proxy::Follow, ProxyMode::Custom, "socks5://user:p@a", "").unwrap_err(),
            NetworkIssue::SocksCredentials
        );
        for (url, bypass) in [
            ("", ""),
            ("http://proxy.invalid/route", ""),
            ("http://proxy.invalid:0", ""),
            ("http://proxy.invalid/route/..", ""),
            ("http://proxy.invalid?", ""),
            ("https://proxy.invalid/#", ""),
            ("https://proxy.invalid", "bad@x"),
        ] {
            assert_eq!(
                proxy_change(&Proxy::Follow, ProxyMode::Custom, url, bypass).unwrap_err(),
                NetworkIssue::Invalid
            );
        }
    }
}
