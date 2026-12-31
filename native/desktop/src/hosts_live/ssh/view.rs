use super::*;
use crate::{
    hosts_live::{
        HostConnState, pairing_failure_message, safe_error_message,
        view::{PillTone, ghost_btn, primary_btn, secondary_btn, status_pill},
    },
    settings::{
        SectionId,
        controls::{
            card, first_group_head, inline_select_menu, segmented_enabled, select_trigger,
            setting_row, switch_btn,
        },
    },
    ui::{col, row},
};
use gpui::{Div, div, prelude::*, px};

pub(super) mod binding;
mod picker;

fn note(t: Theme, text: impl Into<String>) -> Div {
    div()
        .text_size(px(t.ui - 1.))
        .line_height(px(17.))
        .text_color(t.c("shell-muted"))
        .child(text.into())
}

impl ManageError {
    fn message(&self, t: Theme, host: &HostItem) -> String {
        let key = match self.reason.as_str() {
            "busy" => "hosts.page.ssh.busy",
            "other_host" if self.request.action == Action::Address => "hosts.page.ssh.otherAddress",
            "other_host" => "hosts.page.ssh.otherHost",
            "uninstall_running" => "hosts.page.uninstall.running",
            "uninstall_foreign" => "hosts.page.uninstall.foreign",
            "conflict" | "not_found" | "operation_restricted" => {
                return safe_error_message(t, &self.reason).to_owned();
            }
            _ => match self.request.action {
                Action::Address => "hosts.page.ssh.failed.address",
                Action::Startup => "hosts.page.ssh.failed.startup",
                Action::Idle => "hosts.page.ssh.failed.idleTimeout",
                Action::Uninstall => "hosts.page.ssh.failed.uninstall",
            },
        };
        let target = if self.request.action == Action::Address {
            self.request.target.as_str()
        } else {
            host.ssh_target.as_deref().unwrap_or_default()
        };
        let mut text = t
            .setting(key)
            .replace("{{name}}", &host.name)
            .replace("{{target}}", target)
            .replace("{{path}}", self.detail.as_deref().unwrap_or("kettu"));
        if self.reason.starts_with("ssh_") {
            text.push(' ');
            text.push_str(pairing_failure_message(t, &self.reason));
        }
        text
    }
}

fn timeout_label(t: Theme, value: u16) -> String {
    if value == 0 {
        t.setting("hosts.page.ssh.idleTimeout.off").to_owned()
    } else {
        t.setting("hosts.page.ssh.idleTimeout.minutes")
            .replace("{{count}}", &value.to_string())
    }
}

fn presets(current: u16) -> Vec<u16> {
    let mut options = vec![0, 5, 10, 15, 30, 60];
    if let Err(i) = options.binary_search(&current) {
        options.insert(i, current);
    }
    options
}

impl Workbench {
    pub(in crate::hosts_live) fn render_ssh_host_section(
        &self,
        host: &HostItem,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let rows = self.settings.row_state();
        let busy = self.live_hosts.is_busy() || host.is_removed();
        let status = &host.ssh_status;
        let label = |key: &str| t.setting(key).replace("{{name}}", &host.name);
        let target = host.ssh_target.as_deref().unwrap_or_default();
        let display = host.ssh_port.map_or_else(
            || target.to_owned(),
            |port| {
                t.setting("hosts.page.ssh.targetPort")
                    .replace("{{target}}", target)
                    .replace("{{port}}", &port.to_string())
            },
        );
        let id = host.id.clone();
        let connection = match host.state {
            HostConnState::Stopped => div().into_any_element(),
            _ if busy || status.retrying => status_pill(
                t,
                PillTone::Neutral,
                if status.retrying {
                    t.setting("hosts.state.connecting")
                } else {
                    t.tr("Working…", "处理中…")
                },
            )
            .into_any_element(),
            HostConnState::Online | HostConnState::Connecting => ghost_btn(
                t,
                "computer-ssh-disconnect",
                t.setting("hosts.page.ssh.disconnect"),
                cx,
                move |app, window, cx| app.stage_disconnect_live_host(id.clone(), None, window, cx),
            )
            .into_any_element(),
            HostConnState::Offline => primary_btn(
                t,
                "computer-ssh-connect",
                t.setting(if host.disconnected || status.standby() {
                    "hosts.page.ssh.connect"
                } else {
                    "hosts.page.ssh.reconnect"
                }),
                None,
                cx,
                move |app, _, cx| app.reconnect_live_host(id.clone(), cx),
            )
            .into_any_element(),
        };
        let route = if host.online {
            "SSH"
        } else {
            t.setting("hosts.page.notConnected")
        };
        let id = host.id.clone();
        let change = secondary_btn(
            t,
            "computer-ssh-address",
            t.setting("hosts.page.ssh.change"),
            None,
            cx,
            move |app, window, cx| {
                if !busy {
                    app.edit_ssh_host(&id, window, cx)
                }
            },
        )
        .when(busy, |el| el.opacity(0.5).cursor_default());
        let mut body = card(t, false)
            .child(setting_row(
                t,
                "host-route",
                rows,
                true,
                t.setting("hosts.page.route"),
                Some(route),
                connection,
            ))
            .child(setting_row(
                t,
                "host-ssh-target",
                rows,
                false,
                t.setting("hosts.page.sshTarget"),
                Some(&display),
                change,
            ));
        if self.local_ssh_available()
            && !host.is_removed()
            && (status.ssh_server_id.is_some()
                || (host.disconnected && !status.ssh_has_identity_file))
        {
            body = self.ssh_binding_row(body, host, cx);
        }
        if let Some(startup) = status.ssh_startup {
            let hint = match startup {
                Startup::OnLaunch => "hosts.page.ssh.startup.hint.on_launch",
                Startup::OnDemand => "hosts.page.ssh.startup.hint.on_demand",
                Startup::Manual => "hosts.page.ssh.startup.hint.manual",
            };
            let options = [
                (
                    Startup::OnLaunch,
                    t.setting("hosts.page.ssh.startup.on_launch"),
                ),
                (
                    Startup::OnDemand,
                    t.setting("hosts.page.ssh.startup.on_demand"),
                ),
                (Startup::Manual, t.setting("hosts.page.ssh.startup.manual")),
            ];
            let control = segmented_enabled(
                t,
                "host-ssh-mode",
                startup,
                &options,
                !busy,
                cx,
                move |app, mode, _, cx| {
                    let Some(SubPage::HostDetail(id)) = app.settings.subpage.as_ref() else {
                        return;
                    };
                    if mode == startup
                        || app
                            .known_ssh_host(id)
                            .and_then(|h| h.ssh_status.ssh_startup)
                            != Some(startup)
                    {
                        return;
                    }
                    app.manage_ssh_host(
                        id.clone(),
                        Action::Startup,
                        json!({"policy":{"kind":"startup","startup":mode.as_wire()}}),
                        cx,
                    );
                },
            );
            body = body.child(setting_row(
                t,
                "host-ssh-startup",
                rows,
                false,
                t.setting("hosts.page.ssh.startup.name"),
                Some(t.setting(hint)),
                control,
            ));
        }
        if let Some(minutes) = status.idle_timeout() {
            const MENU: &str = "host-ssh-idle-timeout";
            let current = timeout_label(t, minutes);
            let trigger = if busy {
                note(t, current).into_any_element()
            } else {
                select_trigger(t, MENU, self.settings.open_menu, None, &current, cx)
                    .into_any_element()
            };
            body = body.child(setting_row(
                t,
                "host-ssh-idle",
                rows,
                false,
                t.setting("hosts.page.ssh.idleTimeout.name"),
                Some(t.setting("hosts.page.ssh.idleTimeout.description")),
                trigger,
            ));
            if !busy && self.settings.open_menu == Some(MENU) {
                let labels = presets(minutes)
                    .into_iter()
                    .map(|n| (n, timeout_label(t, n)))
                    .collect::<Vec<_>>();
                let items = labels
                    .iter()
                    .map(|(n, text)| (*n, text.as_str(), None))
                    .collect::<Vec<_>>();
                let id = host.id.clone();
                body = body.child(inline_select_menu(
                    t,
                    MENU,
                    minutes,
                    &items,
                    cx,
                    move |app, next, _, cx| {
                        app.settings.open_menu = None;
                        if next != minutes
                            && app
                                .known_ssh_host(&id)
                                .and_then(|h| h.ssh_status.idle_timeout())
                                == Some(minutes)
                        {
                            app.manage_ssh_host(
                                id.clone(),
                                Action::Idle,
                                json!({"policy":{"kind":"idle_timeout","minutes":next}}),
                                cx,
                            );
                        }
                        cx.notify();
                    },
                ));
            }
        }
        if !host.version.is_empty() {
            let updates = secondary_btn(
                t,
                "host-ssh-updates",
                t.tr("Updates", "更新"),
                None,
                cx,
                |app, _, cx| {
                    app.settings.open_section(SectionId::Updates);
                    app.ensure_fleet_updates(cx);
                    cx.notify();
                },
            );
            body = body.child(setting_row(
                t,
                "host-ssh-version",
                rows,
                false,
                "Oinas",
                Some(&host.version),
                updates,
            ));
        }
        let hint = if host.disconnected {
            label("remote.topology.disconnect.computerDone")
        } else {
            label("hosts.page.sshNote").replace("{{target}}", target)
        };
        let mut section = col()
            .child(first_group_head(
                t,
                t.setting("hosts.page.connection"),
                None,
                None,
                None,
            ))
            .child(body)
            .child(note(t, hint).mt(px(6.)).px(px(4.)));
        if let Some(err) = &self.live_hosts.ssh.error
            && err.request.host_id == host.id
            && matches!(err.request.action, Action::Idle | Action::Startup)
        {
            section = section.child(note(t, err.message(t, host)).text_color(t.c("danger")));
        }
        section
    }

    pub(in crate::hosts_live) fn ssh_remove_error(&self, host: &HostItem) -> Option<Div> {
        self.live_hosts
            .ssh
            .error
            .as_ref()
            .filter(|e| e.request.action == Action::Uninstall && e.request.host_id == host.id)
            .map(|e| {
                note(self.theme, e.message(self.theme, host)).text_color(self.theme.c("danger"))
            })
    }

    pub(in crate::hosts_live) fn ssh_remove_options(
        &self,
        host: &HostItem,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let rows = self.settings.row_state();
        let ssh = &self.live_hosts.ssh;
        let busy = self.live_hosts.is_busy();
        let label = |key: &str| t.setting(key).replace("{{name}}", &host.name);
        let uninstall = switch_btn(
            t,
            "ssh-remove-uninstall",
            ssh.uninstall,
            busy,
            cx,
            |app, _, cx| {
                let ssh = &mut app.live_hosts.ssh;
                if ssh.uninstall {
                    ssh.reset_remove();
                } else {
                    ssh.uninstall = true;
                    app.check_ssh_running_work(cx);
                }
                cx.notify();
            },
        );
        let mut options = card(t, false).child(setting_row(
            t,
            "host-ssh-remove-option",
            rows,
            true,
            &label("hosts.page.uninstall.option"),
            Some(t.setting("hosts.page.uninstall.optionHint")),
            uninstall,
        ));
        if ssh.uninstall {
            let data = switch_btn(
                t,
                "ssh-remove-data",
                ssh.delete_data,
                busy,
                cx,
                |app, _, cx| {
                    let ssh = &mut app.live_hosts.ssh;
                    if ssh.uninstall {
                        ssh.delete_data = !ssh.delete_data;
                    }
                    cx.notify();
                },
            );
            let folder = if host.platform == "darwin" {
                "~/Library/Application Support/Kettu Daemon"
            } else {
                "~/.local/share/kettu"
            };
            let hint = label("hosts.page.uninstall.dataHint").replace("{{folder}}", folder);
            options = options.child(setting_row(
                t,
                "host-ssh-delete-option",
                rows,
                false,
                t.setting("hosts.page.uninstall.data"),
                Some(&hint),
                data,
            ));
        }
        let mut panel = col().mt(px(10.)).gap(px(6.)).child(options);
        if ssh.uninstall {
            if ssh.checking_work() {
                panel = panel.child(note(t, label("hosts.page.uninstall.checking")));
            } else if let Some(work) = &ssh.work {
                if work.sessions > 0 || work.terminals > 0 || work.background > 0 {
                    let (s, term, bg) = (work.sessions, work.terminals, work.background);
                    let counts = if t.zh {
                        format!("{s} 个会话，{term} 个终端，{bg} 个后台进程")
                    } else {
                        format!("Sessions {s} · Terminals {term} · Background processes {bg}")
                    };
                    panel = panel
                        .child(note(t, label("hosts.page.uninstall.activeWork")))
                        .child(note(t, counts).text_color(t.c("danger")));
                }
                if work.systemd_cgroup_kill {
                    panel = panel.child(note(t,t.tr("Stopping the service also stops background processes in its systemd group.","停止服务也会终止其 systemd 组中的后台进程。")));
                }
            } else {
                panel = panel
                    .child(
                        note(t, label("hosts.page.uninstall.checkFailed"))
                            .text_color(t.c("settings-warn-ink")),
                    )
                    .child(row().child(ghost_btn(
                        t,
                        "ssh-check-again",
                        t.setting("hosts.page.uninstall.checkAgain"),
                        cx,
                        |app, _, cx| app.check_ssh_running_work(cx),
                    )));
            }
        }
        panel
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn includes_existing_nonstandard_idle_setting_without_duplicating_a_preset() {
        assert_eq!(presets(10), [0, 5, 10, 15, 30, 60]);
        assert_eq!(presets(23), [0, 5, 10, 15, 23, 30, 60]);
    }
}
