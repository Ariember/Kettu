//! A paired computer never inherits credentials by name or address alone.
use super::*;
use crate::ssh_live::{Snapshot as Vault, SshAuthType, SshServer, SshSignIn};

const MENU: &str = "host-ssh-binding";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::hosts_live::ssh) struct Choice {
    host: String,
    revision: u64,
    vault: Option<u64>,
    server: Option<String>,
}

fn available(host: &HostItem) -> bool {
    host.is_ssh
        && host.disconnected
        && !host.online
        && host.state == HostConnState::Offline
        && !host.ssh_status.ssh_has_identity_file
}

fn matches_server(host: &HostItem, vault: &Vault, server: &SshServer) -> bool {
    available(host)
        && vault.enabled
        && server.has_host_key
        && server.sign_in == SshSignIn::Credential
        && server.proxy_jump.is_none()
        && host.ssh_port.unwrap_or(22) == server.port
        && host
            .ssh_target
            .as_deref()
            .is_some_and(|target| target == format!("{}@{}", server.username, server.host))
        && vault.credentials.iter().any(|key| {
            server.credential_id.as_ref() == Some(&key.id)
                && (vault.encrypted_secrets
                    || matches!(key.auth_type, SshAuthType::SshAgent)
                    || (key.auth_type == SshAuthType::KeyFile && !key.has_passphrase))
        })
}

impl Choice {
    fn request(&self, host: &HostItem, revision: u64, vault: Option<&Vault>) -> Option<Value> {
        if self.host != host.id
            || !available(host)
            || self.revision != revision
            || self.server == host.ssh_status.ssh_server_id
        {
            return None;
        }
        let mut data = json!({"action":"bindSshServer","hostId":host.id,"expectedRevision":revision,
            "confirmed":true,"serverId":self.server});
        if let Some(id) = &self.server {
            let current = vault?;
            if self.vault != Some(current.revision)
                || !current
                    .servers
                    .iter()
                    .any(|s| s.id == *id && matches_server(host, current, s))
            {
                return None;
            }
            data["expectedSshRevision"] = json!(current.revision);
        }
        Some(data)
    }
}

impl Workbench {
    fn apply_ssh_binding(&mut self, choice: &Choice, cx: &mut Context<Self>) {
        if self.live_hosts.is_busy()
            || self.live_ssh.busy()
            || !self.local_ssh_available()
            || self.live_hosts.ssh.binding.as_ref() != Some(choice)
            || !matches!(&self.settings.subpage,Some(SubPage::HostDetail(id)) if id==&choice.host)
        {
            return;
        }
        let Some(snapshot) = self.live_hosts.snapshot.as_ref() else {
            return;
        };
        let Some(data) = snapshot.host(&choice.host).and_then(|host| {
            choice.request(host, snapshot.revision, self.live_ssh.snapshot.as_ref())
        }) else {
            return;
        };
        self.live_hosts.ssh.binding = None;
        self.request_hosts(data, PendingKind::Mutation(None), cx);
    }

    pub(super) fn ssh_binding_row(
        &self,
        mut body: Div,
        host: &HostItem,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let Some(snapshot) = self.live_hosts.snapshot.as_ref() else {
            return body;
        };
        let revision = snapshot.revision;
        let vault = self.live_ssh.snapshot.as_ref();
        let selected = &host.ssh_status.ssh_server_id;
        let current = match selected {
            None => "OpenSSH",
            Some(id) => vault
                .and_then(|v| v.servers.iter().find(|s| s.id == *id))
                .map(SshServer::display_name)
                .unwrap_or(t.tr("Saved server", "已保存的服务器")),
        };
        let busy = self.live_hosts.is_busy() || self.live_ssh.busy() || !available(host);
        let open = self.settings.open_menu == Some(MENU);
        let control = if busy {
            note(
                t,
                if self.live_ssh.loading {
                    t.tr("Loading…", "加载中…")
                } else {
                    current
                },
            )
            .into_any_element()
        } else {
            secondary_btn(
                t,
                MENU,
                if open {
                    t.tr("Cancel", "取消")
                } else {
                    t.tr("Choose", "选择")
                },
                None,
                cx,
                move |app, _, cx| {
                    app.live_hosts.ssh.binding = None;
                    app.settings.open_menu = if open { None } else { Some(MENU) };
                    if !open {
                        app.load_live_ssh(cx)
                    }
                    cx.notify()
                },
            )
            .into_any_element()
        };
        body = body.child(setting_row(
            t,
            "host-ssh-sign-in",
            self.settings.row_state(),
            false,
            t.tr("SSH sign-in", "SSH 登录方式"),
            Some(current),
            control,
        ));
        if busy {
            return body;
        }
        if open {
            if self.live_ssh.load_error.is_some() {
                return body.child(note(
                    t,
                    t.tr(
                        "Could not load SSH servers. Close and retry.",
                        "无法加载 SSH 服务器，请关闭后重试。",
                    ),
                ));
            }
            let Some(v) = vault else { return body };
            let entries: Vec<_> = v
                .servers
                .iter()
                .filter(|s| matches_server(host, v, s))
                .collect();
            if entries.is_empty() && selected.is_none() {
                return body.child(note(
                    t,
                    t.tr(
                        "No trusted SSH server matches this user, host and port.",
                        "没有与此用户名、地址和端口匹配的受信任 SSH 服务器。",
                    ),
                ));
            }
            let mut items = vec![(0usize, "OpenSSH", None)];
            for (i, server) in entries.iter().enumerate() {
                items.push((i + 1, server.display_name(), Some(server.alias.as_str())));
            }
            let index = selected.as_ref().map_or(0, |id| {
                entries
                    .iter()
                    .position(|s| s.id == *id)
                    .map_or(usize::MAX, |i| i + 1)
            });
            let ids: Vec<_> = entries.iter().map(|s| s.id.clone()).collect();
            let host = host.id.clone();
            let rev = v.revision;
            body = body.child(inline_select_menu(
                t,
                MENU,
                index,
                &items,
                cx,
                move |app, pick, _, cx| {
                    app.settings.open_menu = None;
                    if pick != index && pick <= ids.len() {
                        app.live_hosts.ssh.binding = Some(Choice {
                            host: host.clone(),
                            revision,
                            vault: (pick > 0).then_some(rev),
                            server: pick.checked_sub(1).map(|i| ids[i].clone()),
                        });
                    }
                    cx.notify()
                },
            ));
        } else if let Some(choice) = self.live_hosts.ssh.binding.as_ref()
            && choice.request(host, revision, vault).is_some()
        {
            let choice = choice.clone();
            let name = choice
                .server
                .as_ref()
                .and_then(|id| vault?.servers.iter().find(|s| s.id == *id))
                .map(|s| format!("{} ({})", s.display_name(), s.alias))
                .unwrap_or_else(|| "OpenSSH".to_owned());
            let buttons = row()
                .gap(px(6.))
                .child(ghost_btn(
                    t,
                    "ssh-bind-no",
                    t.tr("Cancel", "取消"),
                    cx,
                    |app, _, cx| {
                        app.live_hosts.ssh.binding = None;
                        cx.notify()
                    },
                ))
                .child(primary_btn(
                    t,
                    "ssh-bind-yes",
                    t.tr("Confirm", "确认"),
                    None,
                    cx,
                    move |app, _, cx| app.apply_ssh_binding(&choice, cx),
                ));
            body = body.child(setting_row(
                t,
                "host-ssh-confirm",
                self.settings.row_state(),
                false,
                t.tr("Use on next connection", "下次连接时使用"),
                Some(&name),
                buttons,
            ));
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_server_is_explicit_and_bound_to_both_snapshots() {
        let mut host: HostItem = serde_json::from_value(json!({
            "id":"host1","name":"Builder","platform":"linux","online":false,"state":"offline",
            "disconnected":true,"isSsh":true,"sshTarget":"dev@builder","sshPort":2222
        }))
        .unwrap();
        let mut vault: Vault = serde_json::from_value(json!({
            "revision":9,"enabled":true,"encryptedSecrets":true,
            "servers":[{"id":"box","alias":"devbox","host":"builder","port":2222,
                "username":"dev","hasHostKey":true,"signIn":"credential","credentialId":"private"}],
            "credentials":[{"id":"private","name":"Remote","authType":"managed_password"}]
        }))
        .unwrap();
        let choice = Choice {
            host: host.id.clone(),
            revision: 3,
            vault: Some(9),
            server: Some("box".into()),
        };
        assert_eq!(
            choice.request(&host, 3, Some(&vault)),
            Some(json!({"action":"bindSshServer","hostId":"host1",
            "serverId":"box","expectedSshRevision":9,"expectedRevision":3,"confirmed":true}))
        );
        assert!(choice.request(&host, 4, Some(&vault)).is_none());
        vault.revision += 1;
        assert!(choice.request(&host, 3, Some(&vault)).is_none());
        vault.revision = 9;
        for field in [
            "username",
            "host",
            "port",
            "hasHostKey",
            "credentialId",
            "proxyJump",
        ] {
            let mut other = vault.clone();
            let server = &mut other.servers[0];
            match field {
                "username" => server.username = "root".into(),
                "host" => server.host = "different".into(),
                "port" => server.port = 22,
                "hasHostKey" => server.has_host_key = false,
                "credentialId" => server.credential_id = None,
                "proxyJump" => server.proxy_jump = Some("jump".into()),
                _ => unreachable!(),
            }
            assert!(choice.request(&host, 3, Some(&other)).is_none(), "{field}");
        }
        host.online = true;
        assert!(choice.request(&host, 3, Some(&vault)).is_none());
        host.online = false;
        host.ssh_status.ssh_has_identity_file = true;
        assert!(choice.request(&host, 3, Some(&vault)).is_none());
        host.ssh_status.ssh_has_identity_file = false;
        host.ssh_status.ssh_server_id = Some("box".to_owned());
        assert!(choice.request(&host, 3, Some(&vault)).is_none());
        let clear = Choice {
            server: None,
            vault: None,
            ..choice
        };
        assert_eq!(
            clear.request(&host, 3, None),
            Some(json!({"action":"bindSshServer","hostId":"host1",
            "serverId":null,"expectedRevision":3,"confirmed":true}))
        );
    }
}
