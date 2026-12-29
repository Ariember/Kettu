use super::*;
use crate::{
    hosts_live::{
        FormError,
        view::{button, field_block, input_with_state, styled_input},
    },
    ui::icon,
};
use gpui::{FontWeight, uniform_list};

impl Workbench {
    pub(in crate::hosts_live) fn render_host_ssh_form(
        &self,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let ssh = &self.live_hosts.ssh;
        let mut body = col().gap(px(10.));
        let edit = ssh
            .editing
            .as_deref()
            .and_then(|id| self.known_ssh_host(id));
        if let Some(host) = edit {
            let key = if ssh.manual {
                "hosts.page.ssh.changeBody"
            } else {
                "hosts.page.ssh.pickBody"
            };
            body = body.child(note(t, t.setting(key).replace("{{name}}", &host.name)));
            if let Some(p) = &ssh.pending
                && p.action == Action::Address
            {
                return body.child(note(
                    t,
                    t.setting("hosts.page.ssh.checking")
                        .replace("{{target}}", &p.target)
                        .replace("{{name}}", &host.name),
                ));
            }
            if let Some(err) = &ssh.error
                && err.request.action == Action::Address
                && err.request.host_id == host.id
            {
                body = body.child(note(t, err.message(t, host)).text_color(t.c("danger")));
            }
        } else if ssh.editing.is_some() {
            return body.child(note(t, t.setting("hosts.page.gone")).text_color(t.c("danger")));
        } else {
            body = body.child(note(t, t.setting("hosts.add.ssh.note")));
        }
        if !ssh.manual {
            return body.child(self.ssh_alias_picker(busy, cx));
        }
        let (Some(target), Some(port), Some(key)) = (
            &self.live_hosts.ssh_target_input,
            &self.live_hosts.ssh_port_input,
            &self.live_hosts.ssh_key_input,
        ) else {
            return body;
        };
        let invalid = self.live_hosts.form_error;
        let target_bad = matches!(
            invalid,
            Some(FormError::MissingSshTarget | FormError::InvalidSshTarget)
        );
        let port_bad = invalid == Some(FormError::InvalidSshPort);
        let key_bad = invalid == Some(FormError::InvalidKeyFile);
        let target_field = field_block(
            t,
            t.setting("hosts.add.ssh.manual.address"),
            input_with_state(t, target, true, target_bad, busy),
        );
        let port_field = field_block(
            t,
            t.setting("hosts.add.ssh.manual.port"),
            input_with_state(t, port, true, port_bad, busy),
        );
        body = body.child(
            row()
                .gap(px(8.))
                .child(target_field.flex_1().min_w_0())
                .child(port_field.w(px(112.))),
        );
        let options = [
            (false, t.setting("hosts.add.ssh.manual.agent")),
            (true, t.setting("hosts.add.ssh.manual.key")),
        ];
        body = body.child(field_block(
            t,
            t.setting("hosts.add.ssh.manual.signIn"),
            segmented_enabled(
                t,
                "host-ssh-auth",
                ssh.key_file,
                &options,
                !busy,
                cx,
                |app, key, _, cx| {
                    app.live_hosts.ssh.key_file = key;
                    app.live_hosts.form_error = None;
                    app.live_hosts.ssh.error = None;
                    cx.notify();
                },
            ),
        ));
        if ssh.key_file {
            let mut path = row().gap(px(6.)).child(
                input_with_state(t, key, true, key_bad, busy)
                    .flex_1()
                    .min_w_0(),
            );
            if !busy {
                path = path.child(secondary_btn(
                    t,
                    "host-ssh-browse",
                    t.setting("hosts.add.ssh.manual.choose"),
                    None,
                    cx,
                    |app, window, cx| app.choose_host_key(window, cx),
                ));
            }
            body = body.child(field_block(
                t,
                t.setting("hosts.add.ssh.manual.keyPath"),
                path,
            ));
        }
        body = body.child(note(
            t,
            t.setting(if ssh.key_file {
                "hosts.add.ssh.manual.keyHint"
            } else {
                "hosts.add.ssh.manual.agentHint"
            }),
        ));
        let mut footer = row().flex_wrap().gap(px(6.)).justify_between();
        if busy {
            footer = footer.child(status_pill(
                t,
                PillTone::Neutral,
                t.tr("Working…", "处理中…"),
            ));
        } else {
            let pick = t.setting(if edit.is_some() {
                "hosts.page.ssh.fromConfig"
            } else {
                "hosts.add.ssh.manual.back"
            });
            let submit = if edit.is_some() {
                t.setting("hosts.page.save")
            } else {
                t.tr("Review & deploy…", "核对并部署…")
            };
            footer = footer
                .child(ghost_btn(
                    t,
                    "host-ssh-back",
                    pick,
                    cx,
                    |app, window, cx| {
                        app.live_hosts.form_error = None;
                        app.live_hosts.ssh.manual = false;
                        if !app.live_hosts.ssh.config_loaded() {
                            app.read_host_ssh_config(window, cx);
                        }
                        cx.notify();
                    },
                ))
                .child(primary_btn(
                    t,
                    "live-hosts-stage-ssh",
                    submit,
                    None,
                    cx,
                    |app, window, cx| app.stage_ssh_host_add(window, cx),
                ));
        }
        body.child(footer)
    }

    fn ssh_alias_picker(&self, busy: bool, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let ssh = &self.live_hosts.ssh;
        let editing = ssh.editing.is_some();
        let mut header = row().justify_between().child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .child(t.setting("hosts.add.ssh.config.label")),
        );
        if ssh.loading.is_none() {
            header = header.child(ghost_btn(
                t,
                "ssh-alias-refresh",
                t.setting("hosts.add.ssh.config.refresh"),
                cx,
                |app, window, cx| app.read_host_ssh_config(window, cx),
            ));
        }
        let mut body = col().gap(px(8.)).child(header);
        if ssh.loading.is_some() {
            body = body.child(note(t, t.setting("hosts.add.ssh.config.loading")));
        } else if let Some(Config::Failed {
            reason,
            path,
            detail,
        }) = &ssh.config
        {
            let message = match reason.as_str() {
                "ssh_missing" => t.setting("hosts.add.ssh.errors.missing").to_owned(),
                "unreadable" => t
                    .setting("hosts.add.ssh.config.unreadable")
                    .replace("{{path}}", path.as_deref().unwrap_or("~/.ssh/config"))
                    .replace("{{detail}}", detail.as_deref().unwrap_or_default()),
                _ => safe_error_message(t, reason).to_owned(),
            };
            body = body.child(note(t, message).text_color(t.c("danger")));
        } else if let Some(Config::Ok { hosts }) = &ssh.config {
            let mut query = String::new();
            if hosts.len() > 8
                && let Some(filter) = &ssh.filter
            {
                query = filter.read(cx).value().trim().to_owned();
                let search = styled_input(t, filter, false, false).flex_1().min_w_0();
                body = body.child(
                    row()
                        .gap(px(6.))
                        .child(search)
                        .when(!query.is_empty(), |bar| {
                            bar.child(ghost_btn(
                                t,
                                "ssh-alias-clear",
                                t.setting("hosts.add.ssh.config.clearFilter"),
                                cx,
                                |app, window, cx| {
                                    if let Some(filter) = &app.live_hosts.ssh.filter {
                                        filter.update(cx, |s, cx| s.clean(window, cx));
                                    }
                                },
                            ))
                        }),
                );
            }
            let lower = query.to_lowercase();
            let matches = hosts
                .iter()
                .enumerate()
                .filter_map(|(idx, h)| h.matches(&lower).then_some(idx))
                .collect::<Vec<_>>();
            if matches.is_empty() {
                let label = if hosts.is_empty() {
                    t.setting("hosts.add.ssh.config.empty").to_owned()
                } else {
                    t.setting("hosts.add.ssh.config.noMatch")
                        .replace("{{query}}", &query)
                };
                body = body.child(note(t, label).py(px(16.)));
            } else {
                let count = matches.len();
                let list = uniform_list(
                    "host-ssh-config-aliases",
                    count,
                    cx.processor(move |app, range: std::ops::Range<usize>, _, cx| {
                        range
                            .map(|index| app.ssh_alias_row(matches[index], cx))
                            .collect::<Vec<_>>()
                    }),
                )
                .h(px((count.min(5) as f32) * 54.))
                .w_full();
                body = body.child(list);
            }
        }
        let mut footer = row()
            .mt(px(6.))
            .gap(px(8.))
            .flex_wrap()
            .justify_between()
            .child(ghost_btn(
                t,
                "host-ssh-manual",
                t.setting(if editing {
                    "hosts.page.ssh.backToForm"
                } else {
                    "hosts.add.ssh.manual.button"
                }),
                cx,
                |app, window, cx| {
                    app.live_hosts.ssh.manual = true;
                    app.live_hosts.form_error = None;
                    if let Some(input) = &app.live_hosts.ssh_target_input {
                        input.update(cx, |s, cx| s.focus(window, cx));
                    }
                    cx.notify();
                },
            ));
        if !editing && ssh.loading.is_none() && !busy && !ssh.selected.is_empty() {
            let title = t
                .setting("hosts.add.ssh.config.addCount")
                .replace("{{count}}", &ssh.selected.len().to_string());
            footer = footer.child(primary_btn(
                t,
                "host-ssh-add-checked",
                &title,
                None,
                cx,
                |app, _, cx| app.stage_ssh_aliases(cx),
            ));
        }
        body.child(footer)
    }

    fn ssh_alias_row(&self, index: usize, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let ssh = &self.live_hosts.ssh;
        let Some(Config::Ok { hosts }) = &ssh.config else {
            return div();
        };
        let Some(host) = hosts.get(index) else {
            return div();
        };
        let alias = host.alias.clone();
        let editing = ssh.editing.is_some();
        let added = host.host_id.is_some();
        let current = added && host.host_id == ssh.editing;
        let selected = ssh.selected.contains(&alias);
        let mut display = host
            .user
            .as_ref()
            .map_or_else(String::new, |u| format!("{u}@"));
        display.push_str(&host.hostname);
        if host.port != 22 {
            display.push_str(&format!(":{}", host.port));
        }
        if let Some(jump) = &host.proxy_jump {
            display.push_str(" · ");
            display.push_str(
                &t.setting("hosts.add.ssh.config.via")
                    .replace("{{jump}}", jump),
            );
        }
        let label = t
            .setting(if current {
                "hosts.page.ssh.current"
            } else if added {
                "hosts.add.ssh.config.openHost"
            } else if editing {
                "hosts.page.ssh.useAlias"
            } else {
                "hosts.add.ssh.config.pick"
            })
            .replace("{{alias}}", &alias);
        let mut line = button(t, ("host-ssh-alias", index), &label)
            .w_full()
            .h(px(54.))
            .rounded(px(8.))
            .px(px(8.))
            .gap(px(8.))
            .aria_selected(selected)
            .when(editing && added, |el| el.cursor_default().opacity(0.6))
            .when(!editing || !added, |el| {
                el.hover(|s| s.bg(t.c("shell-hover"))).on_click(cx.listener(
                    move |app, _, window, cx| {
                        app.pick_ssh_alias(&alias, window, cx);
                    },
                ))
            });
        if !added && !editing {
            line = line.child(
                div()
                    .size(px(16.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .when(selected, |el| {
                        el.bg(t.c("control-on")).child(icon(
                            "Tick02Icon",
                            14.,
                            t.c("primary-foreground"),
                        ))
                    }),
            );
        }
        let failure = ssh.failures.get(&host.alias);
        let detail = if let Some(reason) = failure {
            note(t, pairing_failure_message(t, reason)).text_color(t.c("danger"))
        } else {
            note(t, display)
        };
        line = line.child(
            col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .truncate()
                        .child(host.alias.clone()),
                )
                .child(detail.truncate()),
        );
        if added || editing {
            let caption = t.setting(if current {
                "hosts.page.ssh.current"
            } else if added {
                "hosts.add.ssh.config.added"
            } else {
                "hosts.page.ssh.use"
            });
            line = line.child(status_pill(t, PillTone::Neutral, caption));
        }
        div().child(line)
    }
}
