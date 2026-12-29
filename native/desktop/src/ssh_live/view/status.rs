use super::{SshServer, SshSignIn};
use crate::{
    Workbench,
    settings::controls::secondary_btn,
    ui::{Theme, col, row},
};
use gpui::{Context, Div, FontWeight, div, prelude::*, px};

impl SshServer {
    pub(super) fn effective_status(&self) -> &str {
        if self.login_issue().is_some() {
            return "signin_failed";
        }
        if let Some(status) = self.check_status.as_deref() {
            return status;
        }
        if self.has_host_key
            && (self.sign_in == SshSignIn::SshConfig || self.credential_id.is_some())
        {
            return "ready";
        }
        if self.sign_in == SshSignIn::Credential && self.credential_id.is_none() {
            return "signin_failed";
        }
        "unchecked"
    }

    pub(super) fn needs_attention(&self) -> bool {
        matches!(
            self.effective_status(),
            "signin_failed" | "new_host_key" | "host_key_changed" | "unreachable"
        )
    }
}

fn count_text(t: Theme, key: &str, count: usize) -> String {
    let suffix = if count == 1 && !t.zh { "one" } else { "other" };
    t.setting(&format!("sshServers.{key}_{suffix}"))
        .replace("{{count}}", &count.to_string())
}

#[derive(Default)]
pub(super) struct Counts {
    total: usize,
    ready: usize,
    signin: usize,
    changed: usize,
    new_key: usize,
    unreachable: usize,
}

impl Counts {
    #[cfg(test)]
    fn new(servers: &[SshServer]) -> Self {
        Self::visible(servers, &Default::default())
    }

    pub(super) fn visible(
        servers: &[SshServer],
        checking: &std::collections::BTreeSet<String>,
    ) -> Self {
        let mut counts = Self {
            total: servers.len(),
            ..Default::default()
        };
        for server in servers {
            if checking.contains(&server.id) {
                continue;
            }
            match server.effective_status() {
                "ready" => counts.ready += 1,
                "signin_failed" => counts.signin += 1,
                "host_key_changed" => counts.changed += 1,
                "new_host_key" => counts.new_key += 1,
                "unreachable" => counts.unreachable += 1,
                _ => {}
            }
        }
        counts
    }

    pub(super) fn attention(&self) -> usize {
        self.new_key + self.signin + self.changed + self.unreachable
    }

    pub(super) fn subtitle(&self, t: Theme) -> String {
        if self.total == 0 {
            return String::new();
        }
        if self.ready == self.total {
            return count_text(t, "list.allReady", self.total);
        }
        let mut parts = Vec::new();
        if self.ready > 0 {
            parts.push(count_text(t, "list.readyPart", self.ready));
        }
        if self.attention() > 0 {
            parts.push(count_text(t, "list.attentionPart", self.attention()));
        }
        if parts.is_empty() {
            return count_text(t, "list.notChecked", self.total);
        }
        t.setting("sshServers.list.summary")
            .replace("{{parts}}", &parts.join(t.setting("sshServers.list.sep")))
    }

    pub(super) fn warning(&self, t: Theme, limited: bool, cx: &mut Context<Workbench>) -> Div {
        let title = count_text(t, "attention.title", self.attention());
        let detail = [
            (self.signin, "attention.signin"),
            (self.new_key, "attention.newKey"),
            (self.changed, "attention.changed"),
            (self.unreachable, "attention.unreachable"),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, key)| count_text(t, key, n))
        .collect::<Vec<_>>()
        .join(t.setting("sshServers.list.sep"));
        row()
            .rounded(px(9.))
            .p(px(12.))
            .gap(px(8.))
            .flex_wrap()
            .justify_between()
            .bg(t.c("settings-warn-bg"))
            .text_color(t.c("settings-warn-ink"))
            .child(
                col()
                    .min_w_0()
                    .flex_1()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(t.ui))
                            .font_weight(FontWeight::MEDIUM)
                            .child(title),
                    )
                    .child(
                        div().text_size(px(t.ui - 1.)).child(
                            t.setting("sshServers.attention.detail")
                                .replace("{{list}}", &detail),
                        ),
                    ),
            )
            .child(secondary_btn(
                t,
                "ssh-filter-attention",
                if limited {
                    t.setting("sshServers.attention.showAll")
                } else {
                    t.setting("sshServers.attention.showOnly")
                },
                None,
                cx,
                move |this, _, cx| {
                    this.live_ssh.only_needs_attention = !limited;
                    this.live_ssh.visible_items = 0;
                    cx.notify();
                },
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(assigned: bool, trusted: bool, status: Option<&str>) -> SshServer {
        serde_json::from_value(json!({
            "id":"test","alias":"test","host":"example.test","port":22,"username":"user",
            "signIn":"credential","credentialId":assigned.then_some("bound"),
            "hasHostKey":trusted,"checkStatus":status,
        }))
        .unwrap()
    }

    #[test]
    fn missing_synced_login_overrides_a_stale_ready_result_until_rebound() {
        let mut server = entry(false, true, Some("ready"));
        for issue in ["waiting_credential", "source_conflict"] {
            server.sync_credential_issue = Some(serde_json::from_value(json!(issue)).unwrap());
            assert_eq!(server.effective_status(), "signin_failed");
            assert_eq!(Counts::new(std::slice::from_ref(&server)).attention(), 1);
        }
        server.credential_id = Some("replacement".to_owned());
        assert_eq!(server.effective_status(), "ready");
        server.credential_id = None;
        server.sign_in = SshSignIn::SshConfig;
        assert_eq!(server.effective_status(), "ready");
    }

    #[test]
    fn last_check_wins_and_unassigned_servers_require_attention() {
        let servers = [
            entry(false, true, None),
            entry(true, true, None),
            entry(true, false, None),
            entry(true, true, Some("new_host_key")),
            entry(true, true, Some("host_key_changed")),
            entry(false, true, Some("unreachable")),
        ];
        let counts = Counts::new(&servers);
        assert_eq!(
            (counts.ready, counts.attention(), counts.unreachable),
            (1, 4, 1)
        );
        assert_eq!(
            servers.iter().filter(|s| s.needs_attention()).count(),
            counts.attention()
        );
        assert_eq!(servers[2].effective_status(), "unchecked");
    }
}
