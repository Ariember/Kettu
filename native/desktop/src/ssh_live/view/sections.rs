use std::collections::BTreeSet;

use gpui::{ClipboardItem, Context, Div, FontWeight, SharedString, Window, div, prelude::*, px};
use gpui_component::input::{Input, InputEvent, InputState};
use time::{OffsetDateTime, UtcOffset};

use crate::{
    Workbench,
    settings::{
        SectionId, SubPage,
        controls::{
            PillTone, card, danger_btn, empty_state_card, ghost_btn, group_head,
            inline_select_menu, nav_row, primary_btn, secondary_btn, select_trigger, setting_row,
            status_pill, subpage_header, switch_btn,
        },
    },
    ssh_live::{
        DeleteTarget, Snapshot, SshAuditEntry, SshForward, SshLease, SshServer, safe_error_text,
    },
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

fn format_lease_remaining(expires_at: Option<i64>, t: Theme) -> String {
    let Some(expires) = expires_at else {
        return t.setting("sshServers.leases.thisSession").to_owned();
    };
    let now = (OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64;
    let diff_sec = expires.saturating_sub(now).max(0) / 1_000;
    let mins = diff_sec / 60;
    if mins >= 60 {
        let hours = mins / 60;
        let rem = mins % 60;
        if rem > 0 {
            t.setting("sshServers.leases.leftHoursMins")
                .replace("{{hours}}", &hours.to_string())
                .replace("{{minutes}}", &rem.to_string())
        } else {
            t.setting("sshServers.leases.leftHours")
                .replace("{{hours}}", &hours.to_string())
        }
    } else if mins > 0 {
        t.setting("sshServers.leases.leftMins")
            .replace("{{minutes}}", &mins.to_string())
    } else {
        t.setting("sshServers.leases.leftSecs")
            .replace("{{seconds}}", &diff_sec.to_string())
    }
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
            .chain(server.name.iter())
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
        let mut root = col().child(match page {
            Some(SubPage::SshCredentials) => subpage_header(
                t,
                "back-from-ssh-subpage",
                t.setting("sections.ssh-servers"),
                t.setting("sshServers.credentials.title"),
                t.setting("sshServers.credentials.subtitle"),
                cx,
                |this, _, cx| {
                    this.live_ssh.close_page();
                    this.settings.subpage = None;
                    cx.notify();
                },
            ),
            Some(SubPage::SshAudit) => subpage_header(
                t,
                "back-from-ssh-subpage",
                t.setting("sections.ssh-servers"),
                t.setting("sshServers.audit.title"),
                t.setting("sshServers.audit.subtitle"),
                cx,
                |this, _, cx| {
                    this.live_ssh.close_page();
                    this.settings.subpage = None;
                    cx.notify();
                },
            ),
            _ => crate::settings::controls::page_header(
                t,
                t.setting("sections.ssh-servers"),
                t.setting("pages.ssh-servers"),
            ),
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
            Some(SubPage::SshCredentials) => self.ssh_credentials_page(&snap, cx),
            Some(SubPage::SshAudit) => self.ssh_audit_page(&snap, window, cx),
            _ => col()
                .child(self.ssh_master_switch(&snap, cx))
                .child(self.ssh_servers_page(&snap, window, cx))
                .child(self.ssh_records(&snap, cx)),
        })
    }

    fn ssh_master_switch(&self, snap: &Snapshot, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let state = self.settings.row_state();
        let live = self.live.is_some();
        let enabled = !snap.enabled;
        let control = switch_btn(
            t,
            "sw-live-ssh-enabled",
            snap.enabled,
            self.live_ssh.busy(),
            cx,
            move |this, _, cx| {
                if live {
                    this.toggle_ssh_enabled(enabled, cx);
                } else {
                    this.settings.ssh_enabled = enabled;
                    cx.notify();
                }
            },
        )
        .into_any_element();
        let enabled_desc = if snap.enabled {
            t.setting("sshServers.enabled.description")
        } else {
            t.setting("sshServers.enabled.offDescription")
        };
        card(t, false).child(setting_row(
            t,
            "devtools-ssh-enabled",
            state,
            true,
            t.setting("sshServers.enabled.name"),
            Some(enabled_desc),
            control,
        ))
    }

    fn ssh_records(&self, snap: &Snapshot, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let state = self.settings.row_state();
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
                t.setting(if count == 1 && !t.zh {
                    "sshServers.list.auditToday_one"
                } else {
                    "sshServers.list.auditToday_other"
                })
                .replace("{{count}}", &count.to_string())
            })
        });
        let rows = [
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
                t.setting("sshServers.list.auditDesc"),
                today,
            ),
        ];
        let mut body = card(t, false);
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
        col()
            .mt(px(14.))
            .gap(px(8.))
            .child(group_head(
                t,
                t.setting("sshServers.list.records"),
                None,
                None,
                None,
            ))
            .child(body)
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
        let (query, search) = if snap.servers.len() >= 10 {
            let (query, field) = self.ssh_filter(t.setting("sshServers.list.search"), window, cx);
            (query, Some(field))
        } else {
            (String::new(), None)
        };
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
        let counts = super::status::Counts::visible(&snap.servers, &self.live_ssh.checking_ids);
        let limited = self.live_ssh.only_needs_attention && counts.attention() > 0;
        let mut servers = snap
            .servers
            .iter()
            .filter(|s| {
                (!limited || (s.needs_attention() && !self.live_ssh.checking_ids.contains(&s.id)))
                    && matches_server(s, &query, current)
            })
            .collect::<Vec<_>>();
        servers.sort_by(|a, b| match (a.groups.first(), b.groups.first()) {
            (Some(a), Some(b)) => a.cmp(b),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        });
        let mut body = col().mt(px(16.)).gap(px(10.));
        let open = self.settings.open_menu;
        let checking_any = !self.live_ssh.checking_ids.is_empty();
        let selecting = self.live_ssh.select_mode || !self.live_ssh.selected_ids.is_empty();
        let actions = row()
            .flex_wrap()
            .gap(px(8.))
            .when(group_options.len() > 2, |el| {
                el.child(select_trigger(
                    t,
                    "ssh-list-groups",
                    open,
                    None,
                    group_options[group],
                    cx,
                ))
            })
            .when(self.live.is_some() && !snap.servers.is_empty(), |el| {
                el.child(
                    secondary_btn(
                        t,
                        "btn-ssh-check-all",
                        if checking_any {
                            t.setting("sshServers.list.checkingAll")
                        } else {
                            t.setting("sshServers.list.checkAll")
                        },
                        Some("RefreshIcon"),
                        cx,
                        move |this, _, cx| {
                            if !checking_any {
                                this.probe_all_ssh_servers(cx)
                            }
                        },
                    )
                    .when(checking_any, |btn| btn.opacity(0.6).cursor_default()),
                )
                .child(ghost_btn(
                    t,
                    "btn-ssh-toggle-select",
                    if selecting {
                        t.tr("Done", "完成")
                    } else {
                        t.tr("Select", "批量选择")
                    },
                    cx,
                    move |this, _, cx| {
                        if selecting {
                            this.live_ssh.select_mode = false;
                            this.live_ssh.selected_ids.clear();
                            if this.live_ssh.confirm == Some(DeleteTarget::Selected) {
                                this.live_ssh.confirm = None;
                            }
                        } else {
                            this.live_ssh.select_mode = true;
                        }
                        cx.notify();
                    },
                ))
            })
            .when(self.live.is_some(), |el| {
                el.child(primary_btn(
                    t,
                    "btn-ssh-add-server",
                    t.setting("sshServers.list.add"),
                    Some("Add01Icon"),
                    cx,
                    |this, window, cx| {
                        this.ssh_add_tab(crate::ssh_live::batch::AddTab::Manual, window, cx)
                    },
                ))
            });
        if snap.servers.is_empty() {
            body = body.child(empty_state_card(
                t,
                "ServerStack02Icon",
                t.setting("sshServers.list.emptyTitle"),
                t.setting("sshServers.list.emptyHint"),
                self.live.is_some().then(|| actions.into_any_element()),
            ));
        } else {
            body = body.child(
                row()
                    .gap(px(8.))
                    .justify_between()
                    .flex_wrap()
                    .child(
                        col()
                            .min_w_0()
                            .gap(px(3.))
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-ink"))
                                    .child(format!(
                                        "{} · {}",
                                        t.setting("sshServers.list.title"),
                                        snap.servers.len()
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(t.ui - 1.))
                                    .text_color(t.c("shell-muted"))
                                    .child(counts.subtitle(t)),
                            ),
                    )
                    .child(actions),
            );
        }
        if counts.attention() > 0 {
            body = body.child(counts.warning(t, limited, cx));
        }
        if let Some(search) = search {
            body = body.child(search);
        }
        if selecting && self.live.is_some() {
            let visible_ids: Vec<String> = servers.iter().map(|s| s.id.clone()).collect();
            body = body.child(self.render_ssh_bulk_toolbar(t, snap, &visible_ids, window, cx));
        }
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
        if servers.is_empty() && !snap.servers.is_empty() {
            body = body.child(
                div()
                    .text_color(t.c("shell-muted"))
                    .child(t.setting("sshServers.list.noMatches")),
            );
        }
        let mut previous: Option<&str> = None;
        for (index, server) in servers
            .iter()
            .take(self.live_ssh.visible_items.max(PAGE))
            .enumerate()
        {
            let group = server.groups.first().map_or("", String::as_str);
            if groups.len() > 1 && previous != Some(group) {
                let title = if group.is_empty() {
                    t.setting("sshServers.groups.other")
                } else {
                    group
                };
                let count = servers[index..]
                    .iter()
                    .take_while(|s| s.groups.first().map_or("", String::as_str) == group)
                    .count();
                body = body.child(group_head(
                    t,
                    &format!("{title} · {count}"),
                    None,
                    None,
                    None,
                ));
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
        let config_names: Vec<&str> = snap
            .servers
            .iter()
            .filter(|s| s.sign_in == crate::ssh_live::SshSignIn::SshConfig)
            .map(|s| s.display_name())
            .take(3)
            .collect();
        if !config_names.is_empty() {
            let note = t
                .setting("sshServers.list.configNote")
                .replace("{{names}}", &config_names.join(", "))
                .replace("<code>", "")
                .replace("</code>", "");
            body = body.child(
                div()
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(note)),
            );
        }
        if snap.enabled && !snap.leases.is_empty() {
            body = body.child(self.render_ssh_leases_section(t, &snap.leases, cx));
        }
        if !snap.forwards.is_empty() {
            body = body.child(self.render_ssh_forwards_section(t, &snap.forwards, cx));
        }
        if snap.leases.is_empty()
            && snap.forwards.is_empty()
            && let (Some(leases), Some(forwards)) = (snap.active_leases, snap.active_forwards)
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

    fn render_ssh_bulk_toolbar(
        &mut self,
        t: Theme,
        snap: &Snapshot,
        visible_ids: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let count = self.live_ssh.selected_ids.len();
        let all_ids = visible_ids.to_vec();
        let selected_vec: Vec<String> = self.live_ssh.selected_ids.iter().cloned().collect();
        let confirming_del = self.live_ssh.confirm == Some(DeleteTarget::Selected);
        let group_input = if let Some(ent) = &self.live_ssh.bulk_group_input {
            ent.clone()
        } else {
            let ent = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(t.setting("sshServers.more.newGroupPlaceholder"))
            });
            self.live_ssh.bulk_group_input = Some(ent.clone());
            ent
        };
        let open = self.settings.open_menu;
        let cred_menu = "ssh-bulk-credential";

        let count_label = if t.zh {
            format!("已选 {count} 台服务器")
        } else {
            format!("{count} selected")
        };

        let mut bar = col()
            .p(px(10.))
            .gap(px(8.))
            .rounded(px(8.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("accent"))
            .child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(t.ui - 0.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-ink"))
                                    .child(SharedString::from(count_label)),
                            )
                            .child(ghost_btn(
                                t,
                                "btn-ssh-bulk-select-all",
                                t.setting("sshServers.importTab.selectAll"),
                                cx,
                                move |this, _, cx| {
                                    for id in &all_ids {
                                        this.live_ssh.selected_ids.insert(id.clone());
                                    }
                                    cx.notify();
                                },
                            ))
                            .when(count > 0, |el| {
                                el.child(ghost_btn(
                                    t,
                                    "btn-ssh-bulk-clear",
                                    t.setting("sshServers.importTab.selectNone"),
                                    cx,
                                    |this, _, cx| {
                                        this.live_ssh.selected_ids.clear();
                                        if this.live_ssh.confirm == Some(DeleteTarget::Selected) {
                                            this.live_ssh.confirm = None;
                                        }
                                        cx.notify();
                                    },
                                ))
                            }),
                    )
                    .when(count > 0, |el| {
                        el.child(if confirming_del {
                            row()
                                .gap(px(6.))
                                .child(ghost_btn(
                                    t,
                                    "btn-ssh-bulk-del-cancel",
                                    t.setting("sshServers.actions.cancel"),
                                    cx,
                                    |this, _, cx| {
                                        this.live_ssh.confirm = None;
                                        cx.notify();
                                    },
                                ))
                                .child(danger_btn(
                                    t,
                                    "btn-ssh-bulk-del-ok",
                                    t.tr("Confirm delete", "确认删除"),
                                    true,
                                    cx,
                                    |this, _, cx| this.confirm_delete_selected_ssh_servers(cx),
                                ))
                        } else {
                            let probe_ids = selected_vec.clone();
                            row()
                                .flex_wrap()
                                .gap(px(6.))
                                .child(secondary_btn(
                                    t,
                                    "btn-ssh-bulk-check",
                                    t.setting("sshServers.actions.check"),
                                    Some("RefreshIcon"),
                                    cx,
                                    move |this, _, cx| {
                                        this.probe_ssh_servers(probe_ids.clone(), false, cx)
                                    },
                                ))
                                .child(ghost_btn(
                                    t,
                                    "btn-ssh-bulk-tier-std",
                                    t.tr("Standard", "标准"),
                                    cx,
                                    |this, _, cx| {
                                        this.bulk_update_ssh_servers(
                                            serde_json::json!({ "tier": "standard" }),
                                            cx,
                                        )
                                    },
                                ))
                                .child(ghost_btn(
                                    t,
                                    "btn-ssh-bulk-tier-prod",
                                    t.setting("sshServers.badges.production"),
                                    cx,
                                    |this, _, cx| {
                                        this.bulk_update_ssh_servers(
                                            serde_json::json!({ "tier": "production" }),
                                            cx,
                                        )
                                    },
                                ))
                                .child(select_trigger(
                                    t,
                                    cred_menu,
                                    open,
                                    None,
                                    t.tr("Bind sign-in…", "绑定登录方式…"),
                                    cx,
                                ))
                                .child(danger_btn(
                                    t,
                                    "btn-ssh-bulk-del",
                                    t.tr("Delete selected", "删除所选"),
                                    false,
                                    cx,
                                    |this, _, cx| {
                                        this.live_ssh.confirm = Some(DeleteTarget::Selected);
                                        cx.notify();
                                    },
                                ))
                        })
                    }),
            );

        if count > 0 {
            let group_ent = group_input.clone();
            bar = bar.child(
                row()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(div().w(px(170.)).child(Input::new(&group_input).w_full()))
                    .child(secondary_btn(
                        t,
                        "btn-ssh-bulk-set-group",
                        t.tr("Set group", "设为分组"),
                        None,
                        cx,
                        move |this, _, cx| {
                            let val = group_ent.read(cx).value().trim().to_owned();
                            let groups: Vec<String> =
                                if val.is_empty() { vec![] } else { vec![val] };
                            this.bulk_update_ssh_servers(
                                serde_json::json!({ "replaceGroups": groups }),
                                cx,
                            );
                        },
                    )),
            );
            if open == Some(cred_menu) {
                let mut options: Vec<(usize, &str, Option<&str>)> = vec![
                    (0, t.setting("sshServers.login.methodConfig"), None),
                    (1, t.setting("sshServers.fields.unboundCredential"), None),
                ];
                options.extend(
                    snap.credentials
                        .iter()
                        .enumerate()
                        .map(|(i, c)| (i + 2, c.name.as_str(), Some(super::auth_label(c, t)))),
                );
                let cred_ids: Vec<String> = snap.credentials.iter().map(|c| c.id.clone()).collect();
                bar = bar.child(inline_select_menu(
                    t,
                    cred_menu,
                    0,
                    &options,
                    cx,
                    move |this, idx, _, cx| {
                        let patch = match idx {
                            0 => {
                                serde_json::json!({ "signIn": "ssh_config", "credentialId": null })
                            }
                            1 => {
                                serde_json::json!({ "signIn": "credential", "credentialId": null })
                            }
                            n => {
                                let Some(cid) = cred_ids.get(n - 2) else {
                                    return;
                                };
                                serde_json::json!({ "signIn": "credential", "credentialId": cid })
                            }
                        };
                        this.bulk_update_ssh_servers(patch, cx);
                    },
                ));
            }
        }
        bar
    }

    fn render_ssh_leases_section(
        &self,
        t: Theme,
        leases: &[SshLease],
        cx: &mut Context<Self>,
    ) -> Div {
        let mut section = col().mt(px(8.)).gap(px(6.)).child(
            row()
                .justify_between()
                .child(
                    div()
                        .text_size(px(t.ui - 0.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-ink"))
                        .child(t.setting("sshServers.leases.groupTitle")),
                )
                .when(leases.len() > 1, |el| {
                    el.child(ghost_btn(
                        t,
                        "btn-ssh-revoke-all-leases",
                        t.setting("sshServers.leases.revokeAll"),
                        cx,
                        |this, _, cx| this.revoke_ssh_lease(None, cx),
                    ))
                }),
        );
        for (idx, lease) in leases.iter().enumerate() {
            let lease_id = lease.id.clone();
            let servers_label = if lease.server_aliases.is_empty() {
                lease.server_ids.join(", ")
            } else {
                lease.server_aliases.join(", ")
            };
            let level_label = if lease.level == "exec" {
                t.setting("sshServers.leases.runCommands")
            } else {
                t.setting("sshServers.leases.readOnly")
            };
            let agent = if lease.agent_name.is_empty() {
                t.tr("Agent", "智能体")
            } else {
                lease.agent_name.as_str()
            };
            section = section.child(
                row()
                    .px(px(12.))
                    .py(px(8.))
                    .gap(px(8.))
                    .rounded(px(8.))
                    .bg(t.c("bg-surface"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .justify_between()
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                row()
                                    .flex_wrap()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .text_size(px(t.ui - 1.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("shell-ink"))
                                            .child(SharedString::from(agent.to_owned())),
                                    )
                                    .child(status_pill(t, PillTone::Neutral, level_label)),
                            )
                            .child(
                                div()
                                    .text_size(px(t.ui - 1.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(SharedString::from(format!(
                                        "{servers_label} · {}",
                                        format_lease_remaining(lease.expires_at, t)
                                    ))),
                            ),
                    )
                    .child(ghost_btn(
                        t,
                        ("btn-ssh-revoke-lease", idx),
                        t.setting("sshServers.leases.revoke"),
                        cx,
                        move |this, _, cx| this.revoke_ssh_lease(Some(&lease_id), cx),
                    )),
            );
        }
        section
    }

    fn render_ssh_forwards_section(
        &self,
        t: Theme,
        forwards: &[SshForward],
        cx: &mut Context<Self>,
    ) -> Div {
        let mut section = col().mt(px(8.)).gap(px(6.)).child(
            row()
                .justify_between()
                .child(
                    div()
                        .text_size(px(t.ui - 0.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-ink"))
                        .child(t.setting("sshServers.forwards.title")),
                )
                .when(forwards.len() > 1, |el| {
                    el.child(ghost_btn(
                        t,
                        "btn-ssh-stop-all-forwards",
                        t.setting("sshServers.forwards.stopAll"),
                        cx,
                        |this, _, cx| this.stop_ssh_forward(None, cx),
                    ))
                }),
        );
        for (idx, fwd) in forwards.iter().enumerate() {
            let fwd_id = fwd.id.clone();
            let preview_url = fwd.preview_url.clone();
            let server_label = if fwd.server_alias.is_empty() {
                fwd.server_id.clone()
            } else {
                fwd.server_alias.clone()
            };
            let mapping = format!(
                "{}:{} -> {}:{}",
                fwd.remote_host, fwd.remote_port, fwd.local_host, fwd.local_port
            );
            section = section.child(
                row()
                    .px(px(12.))
                    .py(px(8.))
                    .gap(px(8.))
                    .rounded(px(8.))
                    .bg(t.c("bg-surface"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .justify_between()
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(t.ui - 1.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-ink"))
                                    .child(SharedString::from(server_label)),
                            )
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(t.ui - 2.))
                                    .text_color(t.c("shell-muted"))
                                    .child(SharedString::from(mapping)),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(6.))
                            .when(!preview_url.is_empty(), |el| {
                                let url = preview_url.clone();
                                el.child(ghost_btn(
                                    t,
                                    ("btn-ssh-copy-fwd", idx),
                                    t.setting("sshServers.forwards.copyUrl"),
                                    cx,
                                    move |this, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            url.clone(),
                                        ));
                                        let msg = this
                                            .theme
                                            .setting("sshServers.toast.forwardCopied")
                                            .replace("{{url}}", &url);
                                        this.notice(&msg, cx);
                                    },
                                ))
                            })
                            .child(ghost_btn(
                                t,
                                ("btn-ssh-stop-fwd", idx),
                                t.setting("sshServers.forwards.stop"),
                                cx,
                                move |this, _, cx| this.stop_ssh_forward(Some(&fwd_id), cx),
                            )),
                    ),
            );
        }
        section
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
