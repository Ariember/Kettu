use gpui::{AppContext as _, PathPromptOptions, prelude::*};
use gpui_component::input::InputEvent;

use super::*;
use crate::hosts_live::FormError;

impl Workbench {
    pub(in crate::hosts_live) fn read_host_ssh_config(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.live_hosts.add_open
            || self.live_hosts.ssh.loading.is_some()
            || self.is_remote_workspace()
        {
            return;
        }
        if self.live_hosts.ssh.filter.is_none() {
            let ph = self.theme.setting("hosts.add.ssh.config.filter");
            let filter = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
            self.live_hosts.ssh.filter_sub =
                Some(cx.subscribe(&filter, |_, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                }));
            self.live_hosts.ssh.filter = Some(filter);
        }
        let token = self.send_service("hosts", 0, json!({"action": "sshConfig"}), cx);
        let ssh = &mut self.live_hosts.ssh;
        ssh.manual = false;
        ssh.loading = token;
        if token.is_none() {
            ssh.config = Some(Config::Failed {
                reason: "request_failed".into(),
                path: None,
                detail: None,
            });
        }
        cx.notify();
    }

    pub(in crate::hosts_live) fn close_host_ssh_form(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ssh = &mut self.live_hosts.ssh;
        if ssh.editing.take().is_some() {
            self.live_hosts.add_mode = AddMode::Link;
        }
        ssh.loading = None;
        ssh.filter = None;
        ssh.filter_sub = None;
        ssh.config = None;
        ssh.manual = false;
        ssh.key_file = false;
        ssh.picker_epoch = ssh.picker_epoch.wrapping_add(1);
        ssh.failures.clear();
        ssh.selected.clear();
        ssh.clear_batch();
        ssh.error.take_if(|e| e.request.action == Action::Address);
        for input in [
            &self.live_hosts.ssh_target_input,
            &self.live_hosts.ssh_port_input,
            &self.live_hosts.ssh_key_input,
        ]
        .into_iter()
        .flatten()
        {
            input.update(cx, |s, cx| s.clean(window, cx));
        }
    }

    pub(super) fn edit_ssh_host(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.live_hosts.add_open
            || self.live_hosts.is_busy()
            || self.live_hosts.pairing_in_flight()
            || self.is_remote_workspace()
        {
            return;
        }
        let Some(host) = self.known_ssh_host(id) else {
            return;
        };
        let target = host.ssh_target.clone().unwrap_or_default();
        let port = host.ssh_port.map(|p| p.to_string()).unwrap_or_default();
        let key = host.ssh_status.ssh_has_identity_file;
        self.ensure_live_hosts_inputs(window, cx);
        self.live_hosts.wsl.tab_active = false;
        self.live_hosts.add_mode = AddMode::Ssh;
        self.live_hosts.ssh.editing = Some(id.to_owned());
        self.live_hosts.ssh.manual = true;
        self.live_hosts.ssh.key_file = key;
        self.live_hosts.ssh.error = None;
        self.toggle_live_hosts_add(window, cx);
        self.set_host_ssh_target(target, port, window, cx);
    }

    fn set_host_ssh_target(
        &mut self,
        target: String,
        port: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(input) = &self.live_hosts.ssh_target_input {
            input.update(cx, |s, cx| {
                s.set_value(target, window, cx);
                s.focus(window, cx);
            });
        }
        if let Some(input) = &self.live_hosts.ssh_port_input {
            input.update(cx, |s, cx| s.set_value(port, window, cx));
        }
        if let Some(input) = &self.live_hosts.ssh_key_input {
            input.update(cx, |s, cx| s.clean(window, cx));
        }
        self.live_hosts.form_error = None;
        cx.notify();
    }

    pub(super) fn choose_host_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ssh = &mut self.live_hosts.ssh;
        ssh.picker_epoch = ssh.picker_epoch.wrapping_add(1);
        let epoch = ssh.picker_epoch;
        let dialog = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let selection = dialog.await;
            let _ = cx.update(|window, cx| {
                this.update(cx, |this, cx| {
                    let ssh = &this.live_hosts.ssh;
                    if epoch != ssh.picker_epoch
                        || !ssh.key_file
                        || !ssh.manual
                        || ssh.saving_address()
                        || this.live_hosts.confirm_ssh.is_some()
                        || this.live_hosts.add_mode != AddMode::Ssh
                    {
                        return;
                    }
                    let file = match selection {
                        Ok(Ok(None)) => return,
                        Ok(Ok(Some(paths))) if paths.len() == 1 => {
                            paths[0].to_str().map(str::to_owned)
                        }
                        _ => None,
                    };
                    if let (Some(file), Some(input)) = (file, &this.live_hosts.ssh_key_input) {
                        input.update(cx, |s, cx| s.set_value(file, window, cx));
                        this.live_hosts.form_error = None;
                    } else {
                        this.live_hosts.form_error = Some(FormError::InvalidKeyFile);
                    }
                    cx.notify();
                })
            });
        })
        .detach();
    }

    pub(super) fn pick_ssh_alias(
        &mut self,
        alias: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.live_hosts.add_open || self.live_hosts.ssh.loading.is_some() {
            return;
        }
        let ssh = &mut self.live_hosts.ssh;
        let Some(Config::Ok { hosts }) = &ssh.config else {
            return;
        };
        let Some(machine) = hosts.iter().find(|m| m.alias == alias) else {
            return;
        };
        if ssh.editing.is_some() {
            if machine.host_id.is_some() {
                return;
            }
            ssh.manual = true;
            ssh.key_file = false;
            ssh.error = None;
            self.set_host_ssh_target(alias.into(), String::new(), window, cx);
        } else if let Some(id) = machine.host_id.clone() {
            if self.known_ssh_host(&id).is_none() {
                return;
            }
            self.close_add_computer(window, cx);
            self.open_host_settings(window, cx);
            self.settings.subpage = Some(SubPage::HostDetail(id.clone()));
            self.ensure_remote_devices_loaded(&id, cx);
        } else if !ssh.selected.remove(alias) {
            ssh.selected.insert(alias.to_owned());
        }
        cx.notify();
    }

    pub(super) fn stage_ssh_aliases(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.is_busy()
            || self.live_hosts.pairing_in_flight()
            || !self.live_hosts.add_open
        {
            return;
        }
        let ssh = &mut self.live_hosts.ssh;
        if ssh.editing.is_some() || ssh.loading.is_some() || ssh.manual {
            return;
        }
        let Some(Config::Ok { hosts }) = &ssh.config else {
            return;
        };
        let mut addresses = VecDeque::new();
        for host in hosts
            .iter()
            .filter(|h| h.host_id.is_none() && ssh.selected.contains(&h.alias))
        {
            match validate_ssh_draft(&host.alias, "", "") {
                Ok(address) if address.target == host.alias && address.ssh_port.is_none() => {
                    addresses.push_back(address.target)
                }
                _ => {
                    self.live_hosts.form_error = Some(FormError::InvalidSshTarget);
                    cx.notify();
                    return;
                }
            }
        }
        let Some(target) = addresses.pop_front() else {
            return;
        };
        ssh.queue = addresses;
        self.live_hosts.form_error = None;
        self.live_hosts.confirm_ssh = Some(ValidatedSsh {
            target,
            ssh_port: None,
            identity_file: None,
        });
        cx.notify();
    }

    // The desktop host accepts one active SSH deployment. Only advance the approved list
    // after a terminal reply for the current alias, and stop immediately on cancel/close.
    pub(in crate::hosts_live) fn advance_host_ssh_batch(&mut self, cx: &mut Context<Self>) {
        if !self.live_hosts.add_open || self.live_hosts.is_busy() {
            return;
        }
        let ssh = &mut self.live_hosts.ssh;
        let Some(alias) = ssh.current.as_ref() else {
            return;
        };
        if self.live_hosts.last_error.is_some() {
            ssh.clear_batch();
            return;
        }
        let Some(pair) = self
            .live_hosts
            .snapshot
            .as_ref()
            .and_then(|s| s.pairing.as_ref())
        else {
            return;
        };
        if pair.mode != PairingMode::Ssh
            || pair.ssh_target.as_deref() != Some(alias.as_str())
            || pair.in_flight()
        {
            return;
        }
        if pair.phase == PairingPhase::Cancelled {
            ssh.clear_batch();
            return;
        }
        if pair.phase == PairingPhase::Failed {
            ssh.failures.insert(
                alias.clone(),
                pair.reason.clone().unwrap_or_else(|| "failed".into()),
            );
        } else {
            ssh.failures.remove(alias);
            ssh.selected.remove(alias);
        }
        while let Some(next) = ssh.queue.pop_front() {
            if !ssh.selected.contains(&next) {
                continue;
            }
            ssh.current = Some(next.clone());
            let draft = ValidatedSsh {
                target: next,
                ssh_port: None,
                identity_file: None,
            };
            self.request_hosts(
                draft.payload(),
                PendingKind::Pairing {
                    close_on_reply: false,
                },
                cx,
            );
            return;
        }
        ssh.clear_batch();
        self.dismiss_host_pairing(cx);
    }
}
