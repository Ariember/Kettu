use std::collections::BTreeSet;

use gpui::{Context, Div, Window, div, prelude::*, px};
use gpui_component::input::{Input, InputEvent, InputState};
use time::{OffsetDateTime, UtcOffset};

use crate::{
    Workbench,
    settings::{
        SectionId, SubPage,
        controls::{
            PillTone, card, empty_state_card, ghost_btn, group_head, inline_select_menu, nav_row,
            primary_btn, secondary_btn, select_trigger, setting_row, status_pill, subpage_header,
            switch_btn,
        },
    },
    ssh_live::{ConfirmAction, Snapshot, SshAuditEntry, SshServer, safe_error_text},
    ui::{Theme, col, icon, row},
};

const PAGE: usize = 30;
const ACTIONS: [&str; 8] = [
    "all",
    "grant",
    "revoke",
    "read_file",
    "exec",
    "list_ports",
    "port_forward",
    "blocked",
];

fn action_label(action: &str, t: Theme) -> &'static str {
    match action {
        "all" => t.setting("sshServers.audit.actions.all"),
        "grant" => t.setting("sshServers.audit.actions.grant"),
        "revoke" => t.setting("sshServers.audit.actions.revoke"),
        "read_file" => t.setting("sshServers.audit.actions.read_file"),
        "exec" => t.setting("sshServers.audit.actions.exec"),
        "list_ports" => t.setting("sshServers.audit.actions.list_ports"),
        "port_forward" => t.setting("sshServers.audit.actions.port_forward"),
        "blocked" => t.setting("sshServers.audit.actions.blocked"),
        _ => "SSH",
    }
}

fn audit_time(timestamp: i64) -> String {
    let Ok(utc) = OffsetDateTime::from_unix_timestamp_nanos(i128::from(timestamp) * 1_000_000)
    else {
        return "—".to_owned();
    };
    let (date, zone) =
        UtcOffset::local_offset_at(utc).map_or((utc, " UTC"), |offset| (utc.to_offset(offset), ""));
    format!(
        "{} {:02}:{:02}:{:02}{zone}",
        date.date(),
        date.hour(),
        date.minute(),
        date.second()
    )
}

fn group_values(servers: &[SshServer]) -> Vec<String> {
    let mut groups = servers
        .iter()
        .filter_map(|s| s.groups.first().cloned())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    if !groups.is_empty() && servers.iter().any(|s| s.groups.is_empty()) {
        groups.push(String::new());
    }
    groups
}

fn matches_server(server: &SshServer, query: &str, group: Option<&str>) -> bool {
    if group.is_some_and(|name| {
        if name.is_empty() {
            !server.groups.is_empty()
        } else {
            !server.groups.iter().any(|entry| entry == name)
        }
    }) {
        return false;
    }
    query.is_empty()
        || [&server.alias, &server.host, &server.username, &server.note]
            .into_iter()
            .chain(server.groups.iter())
            .any(|s| s.to_lowercase().contains(query))
}

fn matching_audit<'a>(
    entries: &'a [SshAuditEntry],
    action: &str,
    query: &str,
) -> Vec<&'a SshAuditEntry> {
    entries
        .iter()
        .filter(|entry| {
            (action == "all" || entry.action == action)
                && (query.is_empty()
                    || entry
                        .servers
                        .iter()
                        .any(|s| s.to_lowercase().contains(query))
                    || entry.action.contains(query))
        })
        .collect()
}

fn export_audit(records: &[SshAuditEntry]) -> std::io::Result<String> {
    let mut text = String::new();
    for record in records {
        text.push_str(&serde_json::to_string(record)?);
        text.push('\n');
    }
    Ok(text)
}

impl Workbench {
    pub(crate) fn render_live_ssh_section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let live = self.live.is_some();
        if live {
            self.ensure_ssh_loaded(cx);
        }
        let t = self.theme;
        let ssh = &self.live_ssh;
        let snapshot = if live {
            ssh.snapshot.clone()
        } else {
            Some(Snapshot {
                enabled: self.settings.ssh_enabled,
                ..Default::default()
            })
        };
        let page = self.settings.subpage.clone();
        let header = match page {
            Some(SubPage::SshServers) => Some((
                t.setting("sections.ssh-servers"),
                super::status::Counts::new(snapshot.as_ref().map_or(&[], |s| s.servers.as_slice()))
                    .subtitle(t),
            )),
            Some(SubPage::SshCredentials) => Some((
                t.setting("sshServers.credentials.title"),
                t.setting("sshServers.credentials.subtitle").to_owned(),
            )),
            Some(SubPage::SshAudit) => Some((
                t.setting("sshServers.audit.title"),
                t.setting("sshServers.audit.subtitle").to_owned(),
            )),
            _ => None,
        };
        let mut root = col().child(match header {
            Some((title, desc)) => subpage_header(
                t,
                "back-from-ssh-subpage",
                t.setting("sections.devtools"),
                title,
                &desc,
                cx,
                |this, _, cx| {
                    this.live_ssh.close_page();
                    this.settings.open_section(SectionId::Devtools);
                    cx.notify();
                },
            ),
            None => group_head(t, t.setting("sections.ssh-servers"), None, None, None),
        });
        if let Some((ok, code)) = &ssh.notice {
            root = root.child(
                row()
                    .mt(px(8.))
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .justify_between()
                    .bg(t.c(if *ok {
                        "success-tint"
                    } else {
                        "settings-warn-bg"
                    }))
                    .child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c(if *ok { "success" } else { "settings-warn-ink" }))
                            .child(if *ok {
                                t.tr("SSH settings saved.", "SSH 设置已保存。")
                            } else {
                                safe_error_text(code, t)
                            }),
                    )
                    .child(ghost_btn(
                        t,
                        "btn-ssh-dismiss-notice",
                        t.setting("sshServers.actions.close"),
                        cx,
                        |this, _, cx| {
                            this.live_ssh.notice = None;
                            cx.notify();
                        },
                    )),
            );
        }
        if let Some(code) = &ssh.load_error {
            return root.child(empty_state_card(
                t,
                "ServerStack02Icon",
                t.setting("sections.ssh-servers"),
                safe_error_text(code, t),
                Some(
                    secondary_btn(
                        t,
                        "btn-ssh-retry",
                        t.tr("Retry", "重试"),
                        Some("RefreshIcon"),
                        cx,
                        |this, _, cx| this.load_live_ssh(cx),
                    )
                    .into_any_element(),
                ),
            ));
        }
        let Some(snap) = snapshot else {
            return root.child(
                div()
                    .mt(px(12.))
                    .text_color(t.c("shell-muted"))
                    .child(t.setting("sshServers.loading")),
            );
        };
        root.child(match page {
            Some(SubPage::SshServers) => self.ssh_servers_page(&snap, window, cx),
            Some(SubPage::SshCredentials) => self.ssh_credentials_page(&snap, cx),
            Some(SubPage::SshAudit) => self.ssh_audit_page(&snap, window, cx),
            _ => self.ssh_summary(&snap, cx),
        })
    }

    fn ssh_summary(&self, snap: &Snapshot, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let state = self.settings.row_state();
        let live = self.live.is_some();
        let control = if let Some(ConfirmAction::ToggleEnabled(enabled)) = self.live_ssh.confirm {
            row()
                .gap(px(6.))
                .child(ghost_btn(
                    t,
                    "btn-ssh-toggle-cancel",
                    t.setting("sshServers.actions.cancel"),
                    cx,
                    |this, _, cx| {
                        this.live_ssh.confirm = None;
                        cx.notify();
                    },
                ))
                .child(primary_btn(
                    t,
                    "btn-ssh-toggle-confirm",
                    if enabled {
                        t.tr("Confirm enable", "确认启用")
                    } else {
                        t.tr("Confirm disable", "确认禁用")
                    },
                    None,
                    cx,
                    move |this, _, cx| this.confirm_toggle_ssh_enabled(enabled, cx),
                ))
                .into_any_element()
        } else {
            let enabled = !snap.enabled;
            switch_btn(
                t,
                "sw-live-ssh-enabled",
                snap.enabled,
                self.live_ssh.busy(),
                cx,
                move |this, _, cx| {
                    if live {
                        this.live_ssh.confirm = Some(ConfirmAction::ToggleEnabled(enabled));
                    } else {
                        this.settings.ssh_enabled = enabled;
                    }
                    cx.notify();
                },
            )
            .into_any_element()
        };
        let ready = snap
            .servers
            .iter()
            .filter(|s| s.check_status.as_deref() == Some("ready"))
            .count();
        let count = snap.servers.len();
        let servers_meta = if ready > 0 {
            Some(
                t.setting("sshServers.devtools.readyCount")
                    .replace("{{count}}", &ready.to_string()),
            )
        } else if count > 0 {
            Some(
                if count == 1 {
                    t.setting("sshServers.devtools.serverCount_one")
                } else {
                    t.setting("sshServers.devtools.serverCount_other")
                }
                .replace("{{count}}", &count.to_string()),
            )
        } else {
            None
        };
        let credentials =
            (!snap.credentials.is_empty()).then(|| snap.credentials.len().to_string());
        let today = OffsetDateTime::now_local().ok().and_then(|now| {
            let midnight = now.replace_time(time::Time::MIDNIGHT).unix_timestamp() * 1000;
            let count = snap
                .audit
                .iter()
                .filter(|record| record.timestamp >= midnight)
                .count();
            (count > 0).then(|| {
                t.setting("sshServers.devtools.auditToday")
                    .replace("{{count}}", &count.to_string())
            })
        });
        let server_desc = t
            .setting("sshServers.devtools.serversDesc")
            .replace("<code>", "")
            .replace("</code>", "");
        let rows = [
            (
                "devtools-ssh-servers",
                SubPage::SshServers,
                "ServerStack02Icon",
                t.setting("sshServers.devtools.serversName"),
                server_desc.as_str(),
                servers_meta,
            ),
            (
                "devtools-ssh-credentials",
                SubPage::SshCredentials,
                "Key01Icon",
                t.setting("sshServers.devtools.credentialsName"),
                t.setting("sshServers.devtools.credentialsDesc"),
                credentials,
            ),
            (
                "devtools-ssh-audit",
                SubPage::SshAudit,
                "File02Icon",
                t.setting("sshServers.devtools.auditName"),
                t.setting("sshServers.devtools.auditDesc"),
                today,
            ),
        ];
        let mut body = card(t, false).child(setting_row(
            t,
            "devtools-ssh-enabled",
            state,
            true,
            t.setting("sshServers.enabled.name"),
            Some(t.setting("sshServers.enabled.description")),
            control,
        ));
        for (id, target, glyph, title, desc, meta) in rows {
            let link = nav_row(
                t,
                (id, true, state.narrow),
                Some(icon(glyph, 20., t.c("shell-muted")).into_any_element()),
                (title, Some(desc)),
                meta.as_deref(),
                cx,
                move |this, _, cx| {
                    this.live_ssh.close_page();
                    this.settings.open_menu = None;
                    this.settings.subpage = Some(target.clone());
                    this.settings.scroll_epoch += 1;
                    cx.notify();
                },
            );
            body = body.child(state.apply(link, id, t, false, title));
        }
        body
    }

    fn ssh_filter(
        &mut self,
        placeholder: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (String, Div) {
        let input = if let Some(input) = &self.live_ssh.filter_input {
            input.clone()
        } else {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            self.live_ssh.filter_subscription =
                Some(cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.live_ssh.visible_items = 0;
                        cx.notify();
                    }
                }));
            self.live_ssh.filter_input = Some(input.clone());
            input
        };
        let query = input.read(cx).value().trim().to_lowercase();
        let field = div()
            .min_w(px(130.))
            .flex_1()
            .child(Input::new(&input).w_full());
        (query, field)
    }

    fn ssh_show_more(&self, count: usize, cx: &mut Context<Self>) -> Div {
        let limit = self.live_ssh.visible_items.max(PAGE);
        row().justify_center().when(count > limit, |el| {
            el.child(ghost_btn(
                self.theme,
                "ssh-more",
                self.theme.tr("Show more", "显示更多"),
                cx,
                move |this, _, cx| {
                    this.live_ssh.visible_items = limit.saturating_add(PAGE);
                    cx.notify();
                },
            ))
        })
    }

    fn ssh_servers_page(
        &mut self,
        snap: &Snapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let (query, search) =
            self.ssh_filter(t.setting("sshServers.filter.searchShort"), window, cx);
        let groups = group_values(&snap.servers);
        let group_options = std::iter::once(t.setting("sshServers.filter.allGroups"))
            .chain(groups.iter().map(|g| {
                if g.is_empty() {
                    t.setting("sshServers.groups.other")
                } else {
                    g.as_str()
                }
            }))
            .collect::<Vec<_>>();
        let group = self
            .live_ssh
            .filter_group
            .as_ref()
            .and_then(|current| groups.iter().position(|g| g == current))
            .map_or(0, |i| i + 1);
        let current = group.checked_sub(1).map(|i| groups[i].as_str());
        let counts = super::status::Counts::new(&snap.servers);
        let limited = self.live_ssh.only_needs_attention && counts.attention() > 0;
        let mut servers = snap
            .servers
            .iter()
            .filter(|s| (!limited || s.needs_attention()) && matches_server(s, &query, current))
            .collect::<Vec<_>>();
        servers.sort_by(|a, b| match (a.groups.first(), b.groups.first()) {
            (Some(a), Some(b)) => a.cmp(b),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        });
        let mut body = col().mt(px(16.)).gap(px(10.));
        if counts.attention() > 0 {
            body = body.child(counts.warning(t, limited, cx));
        }
        let open = self.settings.open_menu;
        let actions = row()
            .flex_wrap()
            .gap(px(8.))
            .child(search)
            .when(group_options.len() > 1, |el| {
                el.child(select_trigger(
                    t,
                    "ssh-list-groups",
                    open,
                    None,
                    group_options[group],
                    cx,
                ))
            })
            .when(self.live.is_some(), |el| {
                el.child(primary_btn(
                    t,
                    "btn-ssh-add-server",
                    t.setting("sshServers.actions.addServers"),
                    Some("Add01Icon"),
                    cx,
                    |this, window, cx| {
                        this.ssh_add_tab(crate::ssh_live::batch::AddTab::Config, window, cx)
                    },
                ))
            });
        body = body.child(actions);
        if open == Some("ssh-list-groups") {
            let options: Vec<_> = group_options
                .iter()
                .enumerate()
                .map(|(i, group)| (i, *group, None))
                .collect();
            let values = groups.clone();
            body = body.child(inline_select_menu(
                t,
                "ssh-list-groups",
                group,
                &options,
                cx,
                move |this, i, _, cx| {
                    this.live_ssh.filter_group = i
                        .checked_sub(1)
                        .and_then(|index| values.get(index).cloned());
                    this.live_ssh.visible_items = 0;
                    cx.notify();
                },
            ));
        }
        if let Some(tab) = self.live_ssh.add_tab() {
            body = body.child(self.render_ssh_add_tabs(tab, snap, cx));
        }
        if let Some(batch) = self.live_ssh.import_batch.as_ref() {
            body = body.child(self.render_import_panel(t, batch, cx));
        }
        if let Some(draft) = self.live_ssh.server_draft.as_ref() {
            body = body.child(self.render_server_form(
                t,
                snap,
                draft,
                self.live_ssh.form_error.as_deref(),
                window,
                cx,
            ));
        }
        if self.live_ssh.add_tab().is_some() {
            return body;
        }
        if servers.is_empty() {
            body = body.child(if snap.servers.is_empty() {
                empty_state_card(
                    t,
                    "ServerStack02Icon",
                    t.setting("sshServers.page.emptyTitle"),
                    t.setting("sshServers.page.emptyHint"),
                    None,
                )
            } else {
                div()
                    .text_color(t.c("shell-muted"))
                    .child(t.setting("sshServers.filter.noMatches"))
            });
        }
        let mut previous: Option<&str> = None;
        for (index, server) in servers
            .iter()
            .take(self.live_ssh.visible_items.max(PAGE))
            .enumerate()
        {
            let group = server.groups.first().map_or("", String::as_str);
            if !groups.is_empty() && previous != Some(group) {
                let title = if group.is_empty() {
                    t.setting("sshServers.groups.other")
                } else {
                    group
                };
                body = body.child(group_head(t, title, None, None, None));
                previous = Some(group);
            }
            body = body.child(self.render_server_row(
                t,
                index,
                server,
                self.live_ssh.confirm.as_ref(),
                cx,
            ));
            if let Some(review) = self.ssh_key_review(index, server, snap.revision, cx) {
                body = body.child(review);
            }
        }
        body = body.child(self.ssh_show_more(servers.len(), cx));
        if let (Some(leases), Some(forwards)) = (snap.active_leases, snap.active_forwards)
            && (leases > 0 || forwards > 0)
        {
            let counts = if t.zh {
                format!("{leases} 个活跃租约 · {forwards} 个端口转发")
            } else {
                format!("{leases} active leases · {forwards} port forwards")
            };
            body = body.child(secondary_btn(
                t,
                "btn-ssh-open-access",
                &counts,
                Some("ArrowRight01Icon"),
                cx,
                |this, _, cx| {
                    this.live_ssh.close_page();
                    this.settings.open_section(SectionId::Remote);
                    cx.notify();
                },
            ));
        }
        body
    }

    fn ssh_credentials_page(&self, snap: &Snapshot, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let mut body = col().mt(px(16.)).gap(px(10.));
        if self.live.is_some() {
            body = body.child(row().justify_end().child(primary_btn(
                t,
                "btn-ssh-add-cred",
                t.setting("sshServers.credentials.add"),
                Some("Add01Icon"),
                cx,
                |this, window, cx| this.open_ssh_cred_form(None, window, cx),
            )));
            if !snap.encrypted_secrets {
                body = body.child(
                    div()
                        .text_color(t.c("settings-warn-ink"))
                        .text_size(px(t.ui - 1.))
                        .child(t.tr(
                            "OS encryption is unavailable. Use SSH config, an SSH agent or a local key file without a saved passphrase.",
                            "系统加密不可用，请使用 SSH 配置、SSH Agent 或不保存口令的本地密钥文件。",
                        )),
                );
            }
        }
        if let Some(draft) = &self.live_ssh.cred_draft {
            body = body.child(self.render_cred_form(
                t,
                snap.encrypted_secrets,
                draft,
                self.live_ssh.form_error.as_deref(),
                cx,
            ));
        }
        if snap.credentials.is_empty() {
            body = body.child(empty_state_card(
                t,
                "Key01Icon",
                t.setting("sshServers.credentials.emptyTitle"),
                t.setting("sshServers.credentials.emptyHint"),
                None,
            ));
        }
        for (index, cred) in snap
            .credentials
            .iter()
            .take(self.live_ssh.visible_items.max(PAGE))
            .enumerate()
        {
            body = body.child(self.render_cred_row(
                t,
                index,
                cred,
                self.live_ssh.confirm.as_ref(),
                cx,
            ));
        }
        body.child(self.ssh_show_more(snap.credentials.len(), cx))
    }

    fn ssh_audit_page(
        &mut self,
        snap: &Snapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let (query, search) = self.ssh_filter(
            t.tr("Filter by server or action…", "按服务器或操作筛选…"),
            window,
            cx,
        );
        let choice = self.live_ssh.filter_action;
        let open = self.settings.open_menu;
        let items = matching_audit(&snap.audit, ACTIONS[choice], &query);
        let mut body = col().mt(px(16.)).gap(px(10.)).child(
            row()
                .flex_wrap()
                .gap(px(8.))
                .child(search)
                .child(select_trigger(
                    t,
                    "ssh-audit-filter",
                    open,
                    None,
                    action_label(ACTIONS[choice], t),
                    cx,
                ))
                .when(self.live.is_some(), |el| {
                    el.child(secondary_btn(
                        t,
                        "btn-ssh-refresh",
                        t.setting("sshServers.audit.refresh"),
                        Some("RefreshIcon"),
                        cx,
                        |this, _, cx| this.load_live_ssh(cx),
                    ))
                })
                .when(!items.is_empty(), |el| {
                    el.child(secondary_btn(
                        t,
                        "btn-ssh-export",
                        t.setting("sshServers.audit.export"),
                        None,
                        cx,
                        |this, _, cx| this.export_ssh_audit(cx),
                    ))
                }),
        );
        if open == Some("ssh-audit-filter") {
            let options = ACTIONS
                .iter()
                .enumerate()
                .map(|(i, action)| (i, action_label(action, t), None))
                .collect::<Vec<_>>();
            body = body.child(inline_select_menu(
                t,
                "ssh-audit-filter",
                choice,
                &options,
                cx,
                |this, index, _, _| {
                    this.live_ssh.filter_action = index;
                    this.live_ssh.visible_items = 0;
                },
            ));
        }
        if items.is_empty() {
            return body.child(empty_state_card(
                t,
                "File02Icon",
                t.setting("sshServers.audit.empty"),
                "",
                None,
            ));
        }
        let mut list = card(t, false);
        for entry in items.iter().take(self.live_ssh.visible_items.max(PAGE)) {
            list = list.child(
                row()
                    .px(px(14.))
                    .py(px(10.))
                    .flex_wrap()
                    .gap(px(8.))
                    .justify_between()
                    .child(
                        div()
                            .font_family(self.settings.code_family())
                            .text_size(px(t.ui - 2.))
                            .text_color(t.c("shell-muted"))
                            .child(audit_time(entry.timestamp)),
                    )
                    .child(status_pill(
                        t,
                        PillTone::Neutral,
                        action_label(&entry.action, t),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-ink"))
                            .child(entry.servers.join(", ")),
                    )
                    .child(if entry.ok {
                        status_pill(t, PillTone::Success, t.tr("OK", "成功"))
                    } else {
                        status_pill(t, PillTone::Warning, t.tr("Failed", "失败"))
                    }),
            );
        }
        body.child(list).child(self.ssh_show_more(items.len(), cx))
    }

    fn export_ssh_audit(&mut self, cx: &mut Context<Self>) {
        let ssh = &self.live_ssh;
        let Some(snapshot) = ssh.snapshot.as_ref() else {
            return;
        };
        let query = ssh
            .filter_input
            .as_ref()
            .map(|input| input.read(cx).value().trim().to_lowercase())
            .unwrap_or_default();
        let records: Vec<_> = matching_audit(&snapshot.audit, ACTIONS[ssh.filter_action], &query)
            .into_iter()
            .cloned()
            .collect();
        let t = self.theme;
        let fail = t.tr(
            "Could not export the audit log. Choose a new file.",
            "无法导出审计日志，请选择新文件。",
        );
        let Some(folder) = std::env::home_dir() else {
            self.notice(fail, cx);
            return;
        };
        let dialog = cx.prompt_for_new_path(&folder, Some("ssh-audit.jsonl"));
        cx.spawn(async move |this, cx| {
            let saved = match dialog.await {
                Ok(Ok(None)) => return,
                Ok(Ok(Some(path))) => {
                    cx.background_executor()
                        .spawn(async move {
                            export_audit(&records)
                                .and_then(|text| crate::export::save(&path, &text))
                                .is_ok()
                        })
                        .await
                }
                _ => false,
            };
            let _ = this.update(cx, |this, cx| {
                this.notice(
                    if saved {
                        t.setting("sshServers.audit.exported")
                    } else {
                        fail
                    },
                    cx,
                );
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn filters_by_group_and_text_together() {
        let server = serde_json::from_value(json!({
            "id":"s", "alias":"Build", "host":"example.test", "username":"owner", "port":22,
            "groups":["Backend"], "note":"Some notes", "signIn":"ssh_config"
        }))
        .unwrap();
        for query in ["bui", "backend", "example", "owner", "note"] {
            assert!(matches_server(&server, query, Some("Backend")));
            assert!(!matches_server(&server, query, Some("Other")));
        }
    }

    #[test]
    fn audit_export_only_contains_filtered_projected_fields() {
        let records: Vec<SshAuditEntry> = serde_json::from_value(json!([
            {"timestamp":12,"action":"exec","servers":["Build"],"ok":true,"command":"not exported"},
            {"timestamp":13,"action":"grant","servers":["Build"],"ok":true},
            {"timestamp":14,"action":"exec","servers":["Docs"],"ok":false}
        ]))
        .unwrap();
        let selected: Vec<_> = matching_audit(&records, "exec", "bui")
            .into_iter()
            .cloned()
            .collect();
        assert_eq!(selected.len(), 1);
        let export = export_audit(&selected).unwrap();
        assert_eq!(export.lines().count(), 1);
        assert!(!export.contains("command"));
        assert_eq!(
            serde_json::from_str::<SshAuditEntry>(export.trim()).unwrap(),
            records[0]
        );
    }
}
