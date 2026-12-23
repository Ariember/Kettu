use super::{SshServer, SshSignIn};
use crate::{
    Workbench,
    settings::controls::secondary_btn,
    ui::{Theme, col, row},
};
use gpui::{Context, Div, FontWeight, div, prelude::*, px};

impl SshServer {
    pub(super) fn effective_status(&self) -> &str {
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
    pub(super) fn new(servers: &[SshServer]) -> Self {
        let mut counts = Self {
            total: servers.len(),
            ..Default::default()
        };
        for server in servers {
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
            return t.setting("sshServers.page.emptySub").to_owned();
        }
        let singular = self.total == 1 && !t.zh;
        if self.ready == self.total {
            return t
                .setting(if singular {
                    "sshServers.page.allReady_one"
                } else {
                    "sshServers.page.allReady_other"
                })
                .replace("{{count}}", &self.total.to_string());
        }
        let mut parts = vec![
            t.setting(if singular {
                "sshServers.page.totalOnly_one"
            } else {
                "sshServers.page.totalOnly_other"
            })
            .replace("{{count}}", &self.total.to_string()),
        ];
        for (count, label) in [
            (self.ready, "sshServers.page.readyPart"),
            (self.attention(), "sshServers.page.needYouPart"),
            (self.unreachable, "sshServers.page.unreachablePart"),
        ] {
            if count > 0 {
                parts.push(t.setting(label).replace("{{count}}", &count.to_string()))
            }
        }
        parts.join(" · ")
    }

    pub(super) fn warning(&self, t: Theme, limited: bool, cx: &mut Context<Workbench>) -> Div {
        let affected = self.attention();
        let title = t
            .setting(if affected == 1 && !t.zh {
                "sshServers.summary.title_one"
            } else {
                "sshServers.summary.title_other"
            })
            .replace("{{count}}", &affected.to_string());
        let detail = [
            (
                self.new_key,
                if self.new_key == 1 && !t.zh {
                    "sshServers.summary.newKey_one"
                } else {
                    "sshServers.summary.newKey_other"
                },
            ),
            (self.signin, "sshServers.summary.signin"),
            (self.changed, "sshServers.summary.changed"),
            (
                self.unreachable,
                if self.unreachable == 1 && !t.zh {
                    "sshServers.attention.unreachable_one"
                } else {
                    "sshServers.attention.unreachable_other"
                },
            ),
        ]
        .into_iter()
        .filter(|(count, _)| *count != 0)
        .map(|(count, key)| t.setting(key).replace("{{count}}", &count.to_string()))
        .collect::<Vec<_>>()
        .join(t.setting("sshServers.summary.sep"));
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
                            t.setting("sshServers.summary.join")
                                .replace("{{list}}", &detail),
                        ),
                    ),
            )
            .child(secondary_btn(
                t,
                "ssh-filter-attention",
                if limited {
                    t.setting("sshServers.summary.showAll")
                } else {
                    t.setting("sshServers.summary.showOnlyThese")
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
