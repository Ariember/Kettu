use super::{ServerDraft, ServerFormMode, Snapshot, SshServer, SshSignIn, field_input};
use crate::{
    Workbench,
    settings::controls::{inline_select_menu, select_trigger},
    ui::{col, row},
};
use gpui::{Context, Div, div, prelude::*, px};

fn can_jump(snap: &Snapshot, editing: Option<&str>, candidate: &SshServer) -> bool {
    let mut current = candidate;
    for _ in 0..3 {
        if editing == Some(current.id.as_str()) {
            return false;
        }
        let Some(id) = current.jump_server_id.as_deref() else {
            return true;
        };
        let Some(next) = snap.servers.iter().find(|s| s.id == id) else {
            return false;
        };
        current = next;
    }
    false
}

impl Workbench {
    pub(super) fn server_group_field(&self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let Some(input) = &self.live_ssh.group_input else {
            return div();
        };
        let groups = self
            .live_ssh
            .snapshot
            .iter()
            .flat_map(|snap| &snap.servers)
            .filter_map(|s| s.groups.first().cloned())
            .collect::<std::collections::BTreeSet<_>>();
        let name = input.read(cx).value();
        let mut field = col().gap(px(5.)).child(field_input(
            t,
            t.setting("sshServers.fields.group"),
            input,
            false,
        ));
        if !groups.is_empty() {
            let groups: Vec<_> = std::iter::once(String::new()).chain(groups).collect();
            let current = groups
                .iter()
                .position(|v| v == name.trim())
                .unwrap_or(groups.len());
            let menu = "ssh-edit-group";
            field = field.child(row().child(select_trigger(
                t,
                menu,
                self.settings.open_menu,
                None,
                if current == 0 {
                    t.setting("sshServers.groups.none")
                } else {
                    name.trim()
                },
                cx,
            )));
            if self.settings.open_menu == Some(menu) {
                let mut labels: Vec<_> = groups
                    .iter()
                    .enumerate()
                    .map(|(index, g)| {
                        (
                            index,
                            if index == 0 {
                                t.setting("sshServers.groups.none")
                            } else {
                                g.as_str()
                            },
                            None,
                        )
                    })
                    .collect();
                labels.push((groups.len(), t.setting("sshServers.groups.newGroup"), None));
                let values = groups.clone();
                field = field.child(inline_select_menu(
                    t,
                    menu,
                    current,
                    &labels,
                    cx,
                    move |this, index, window, cx| {
                        if let Some(input) = &this.live_ssh.group_input {
                            let name = values.get(index).cloned().unwrap_or_default();
                            input.update(cx, |state, cx| {
                                state.set_value(name, window, cx);
                                if index == values.len() {
                                    state.focus(window, cx);
                                }
                            });
                        }
                    },
                ));
            }
        }
        field
    }

    pub(super) fn server_jump_field(
        &self,
        snap: &Snapshot,
        draft: &ServerDraft,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let editing = match &draft.mode {
            ServerFormMode::Edit(id) => Some(id.as_str()),
            ServerFormMode::Add => None,
        };
        let menu = "ssh-edit-jump";
        let mut candidates = vec![(None, t.setting("sshServers.fields.noJumpHost"))];
        for server in &snap.servers {
            if can_jump(snap, editing, server) {
                candidates.push((Some(server.id.clone()), server.alias.as_str()));
            }
        }
        let current = candidates
            .iter()
            .position(|(id, _)| id == &draft.jump_server_id)
            .unwrap_or(0);
        let mut field = col()
            .gap(px(4.))
            .child(
                div()
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("shell-muted"))
                    .child(t.setting("sshServers.fields.jumpHost")),
            )
            .child(row().child(select_trigger(
                t,
                menu,
                self.settings.open_menu,
                None,
                candidates[current].1,
                cx,
            )));
        if self.settings.open_menu == Some(menu) {
            let options: Vec<_> = candidates
                .iter()
                .enumerate()
                .map(|(i, (_, alias))| (i, *alias, None))
                .collect();
            let ids: Vec<_> = candidates.iter().map(|(id, _)| id.clone()).collect();
            field = field.child(inline_select_menu(
                t,
                menu,
                current,
                &options,
                cx,
                move |this, index, _, cx| {
                    this.cancel_ssh_draft_probe(cx);
                    if let Some(draft) = &mut this.live_ssh.server_draft
                        && let Some(id) = ids.get(index)
                    {
                        draft.jump_server_id = id.clone();
                        cx.notify();
                    }
                },
            ));
        }
        field
    }

    pub(in crate::ssh_live) fn server_credential_field(
        &self,
        snap: &Snapshot,
        draft: &ServerDraft,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let menu = "ssh-server-credential";
        let current = snap
            .credentials
            .iter()
            .position(|cred| Some(&cred.id) == draft.credential_id.as_ref())
            .map_or(0, |i| i + 1);
        let hint = match (draft.sign_in, current, draft.from_config) {
            (SshSignIn::SshConfig, _, _) => t.setting("sshServers.edit.signInConfigHint"),
            (SshSignIn::Credential, 0, _) => t.setting("sshServers.edit.signInUnboundHint"),
            (SshSignIn::Credential, _, true) => t.setting("sshServers.edit.signInOverrideHint"),
            (SshSignIn::Credential, _, false) => t.setting("sshServers.edit.signInCredentialHint"),
        };
        let mut field = col().gap(px(5.));
        if draft.sign_in == SshSignIn::Credential {
            let summaries = snap
                .credentials
                .iter()
                .map(|cred| cred.menu_summary(t, &snap.servers))
                .collect::<Vec<_>>();
            let mut labels = vec![(0, t.setting("sshServers.fields.unboundCredential"), None)];
            labels.extend(
                snap.credentials
                    .iter()
                    .enumerate()
                    .map(|(i, c)| (i + 1, c.name.as_str(), Some(summaries[i].as_str()))),
            );
            field = field.child(row().child(select_trigger(
                t,
                menu,
                self.settings.open_menu,
                None,
                labels[current].1,
                cx,
            )));
            if self.settings.open_menu == Some(menu) {
                let ids: Vec<_> = snap.credentials.iter().map(|c| c.id.clone()).collect();
                field = field.child(inline_select_menu(
                    t,
                    menu,
                    current,
                    &labels,
                    cx,
                    move |this, index, _, cx| {
                        this.cancel_ssh_draft_probe(cx);
                        if let Some(draft) = &mut this.live_ssh.server_draft {
                            draft.credential_id =
                                index.checked_sub(1).and_then(|i| ids.get(i).cloned());
                            this.live_ssh.draft_probe = None;
                            cx.notify();
                        }
                    },
                ));
            }
        }
        if let Some(i) = current.checked_sub(1) {
            field = field
                .child(snap.credentials[i].login_details(t, self.settings.code_family(), cx))
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-muted"))
                        .child(t.setting("sshServers.login.savedMenuFoot")),
                );
        }
        field.child(
            div()
                .text_size(px(t.ui - 1.))
                .line_height(px(18.))
                .text_color(t.c("shell-muted"))
                .child(hint),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn jump_choices_reject_self_cycles_and_overlong_routes() {
        let servers = (0..5)
            .map(|i| {
                serde_json::from_value(json!({
            "id":format!("s{i}"),"alias":"label","host":"example.test","port":22,"username":"user",
            "signIn":"credential","jumpServerId":(i>0).then(||format!("s{}",i-1))
        })).unwrap()
            })
            .collect::<Vec<_>>();
        let snap = Snapshot {
            servers,
            ..Default::default()
        };
        assert!(can_jump(&snap, None, &snap.servers[2]));
        assert!(!can_jump(&snap, None, &snap.servers[3]));
        assert!(!can_jump(&snap, Some("s2"), &snap.servers[2]));
        assert!(!can_jump(&snap, Some("s0"), &snap.servers[1]));
    }
}
