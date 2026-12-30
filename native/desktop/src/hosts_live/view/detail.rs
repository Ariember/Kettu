//! Known computers in Settings. The host's canonical name and the name of
//! this device on that host are different, separately authorized operations.
use gpui::{
    Context, Div, Entity, Focusable, FontWeight, Subscription, Window, div, prelude::*, px,
};
use gpui_component::input::{InputEvent, InputState};
use serde_json::json;

use super::{
    HostConnState, HostItem, PillTone, StopReason, button, danger_btn, group_note,
    host_state_badge, platform_icon, platform_label, relay_problem_text, render_error_banner,
    render_remove_confirm_banner, status_pill, styled_input, via_label,
};
use crate::{
    Workbench,
    hosts_live::{PendingKind, incoming::now_unix_ms},
    settings::{
        SectionId, SubPage,
        controls::{card, first_group_head, ghost_btn, group_head, secondary_btn, setting_row},
    },
    ui::{Theme, col, icon, row},
    usage_live::{format_local_month_day, format_relative_ago},
};

#[derive(Clone, Copy, Eq, PartialEq)]
enum Name {
    Host,
    Device,
}

impl Name {
    fn value(self, host: &HostItem) -> &str {
        match self {
            Self::Host => &host.name,
            Self::Device => host.device_name.as_deref().unwrap_or_default(),
        }
    }
    fn action(self) -> &'static str {
        match self {
            Self::Host => "rename",
            Self::Device => "renameDevice",
        }
    }
}

pub(in crate::hosts_live) struct NameEditor {
    id: String,
    field: Name,
    before: String,
    generation: u64,
    input: Entity<InputState>,
    _subscription: Subscription,
}

impl HostItem {
    pub(crate) fn search_label(&self, t: Theme) -> String {
        host_meta(t, self, false)
    }
}

fn host_meta(t: Theme, host: &HostItem, detail: bool) -> String {
    let mut parts = vec![platform_label(&host.platform).to_owned()];
    if !host.version.is_empty() {
        parts.push(format!("Oinas {}", host.version));
    }
    if detail && let Some(at) = host.added_at {
        parts.push(
            t.setting("hosts.page.added")
                .replace("{{date}}", &format_local_month_day(at, t)),
        );
    }
    if let Some(system) = &host.system_name {
        parts.push(t.setting("hosts.hostname").replace("{{hostname}}", system));
    }
    if let Some(problem) = host.relay_problem {
        parts.push(relay_problem_text(t, problem).to_owned());
    }
    parts.join(" · ")
}

fn state(t: Theme, host: &HostItem) -> Div {
    let (label, tone) = host_state_badge(t, host);
    let status = if host.state == HostConnState::Offline && host.disconnected {
        t.setting("hosts.state.disconnected").to_owned()
    } else if host.state == HostConnState::Offline
        && host.wsl_paused.is_none()
        && let Some(text) = host.ssh_status.offline_text(t)
    {
        text
    } else if host.state == HostConnState::Offline
        && host.wsl_paused.is_none()
        && let Some(at) = host.last_online_at
    {
        t.setting("hosts.state.offlineSince")
            .replace("{{ago}}", &format_relative_ago(at, now_unix_ms(), t))
    } else {
        label.to_owned()
    };
    let color = match tone {
        PillTone::Success => "success",
        PillTone::Warning => "settings-warn-ink",
        PillTone::Neutral => "shell-faint",
        PillTone::Accent => "control-on",
    };
    row()
        .gap(px(5.))
        .text_size(px(t.ui - 1.))
        .text_color(t.c("shell-muted"))
        .child(div().size(px(6.)).rounded_full().bg(t.c(color)))
        .child(div().truncate().child(status))
}

fn tile(t: Theme, host: &HostItem, large: bool) -> Div {
    row()
        .flex_shrink_0()
        .justify_center()
        .size(px(if large { 42. } else { 32. }))
        .rounded(px(if large { 11. } else { 8. }))
        .bg(t.c("shell-frame"))
        .child(icon(
            platform_icon(&host.platform),
            if large { 21. } else { 16. },
            t.c("shell-muted"),
        ))
}

pub(super) fn other_accounts(t: Theme, count: usize) -> Div {
    let singular = !t.zh && count == 1;
    let label = t
        .setting(if singular {
            "hosts.otherAccount.title_one"
        } else {
            "hosts.otherAccount.title_other"
        })
        .replace("{{count}}", &count.to_string());
    let note = t
        .setting(if singular {
            "hosts.otherAccount.body_one"
        } else {
            "hosts.otherAccount.body_other"
        })
        .replace("{{count}}", &count.to_string());
    row()
        .border_t(px(0.5))
        .border_color(t.c("border-subtle"))
        .px(px(16.))
        .py(px(10.))
        .gap(px(12.))
        .child(icon("UserIcon", 16., t.c("shell-muted")))
        .child(crate::settings::controls::row_label(t, &label, Some(&note)))
}

impl Workbench {
    fn begin_host_name_edit(
        &mut self,
        id: &str,
        field: Name,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_remote_workspace() || self.live.is_none() || self.live_hosts.is_busy() {
            return;
        }
        let Some(host) = self
            .live_hosts
            .snapshot
            .as_ref()
            .and_then(|s| s.host(id))
            .filter(|h| h.online)
        else {
            return;
        };
        let Some(generation) = host.generation else {
            return;
        };
        let before = field.value(host).to_owned();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(before.clone()));
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, input, event: &InputEvent, window, cx| {
                if !matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur)
                    || input.read(cx).is_composing()
                {
                    return;
                }
                if !this
                    .live_hosts
                    .edit_name
                    .as_ref()
                    .is_some_and(|e| &e.input == input)
                {
                    return;
                }
                this.commit_host_name(cx);
                if matches!(event, InputEvent::PressEnter { .. }) {
                    window.blur(cx);
                }
            },
        );
        input.read(cx).focus_handle(cx).focus(window, cx);
        self.live_hosts.last_error = None;
        self.live_hosts.edit_name = Some(NameEditor {
            id: id.to_owned(),
            field,
            before,
            generation,
            input,
            _subscription: subscription,
        });
        cx.notify();
    }

    fn commit_host_name(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.live_hosts.edit_name.take() else {
            return;
        };
        cx.notify();
        let value = edit.input.read(cx).value();
        let name = value.trim();
        if name == edit.before || self.live.is_none() || self.is_remote_workspace() {
            return;
        }
        if name.chars().count() > 64
            || name.contains(char::is_control)
            || (edit.field == Name::Device && name.is_empty())
        {
            self.live_hosts.record_error("invalid_request".into());
            return;
        }
        let current = self.live_hosts.snapshot.as_ref().filter(|s| {
            s.host(&edit.id).is_some_and(|host| {
                host.online
                    && host.generation == Some(edit.generation)
                    && edit.field.value(host) == edit.before
            })
        });
        let Some(snapshot) = current.filter(|_| !self.live_hosts.is_busy()) else {
            self.live_hosts.record_error("conflict".into());
            return;
        };
        self.request_hosts(
            json!({"action":edit.field.action(),"hostId":edit.id,"name":name,
            "generation":edit.generation,"expectedRevision":snapshot.revision}),
            PendingKind::Mutation(None),
            cx,
        );
    }

    pub(crate) fn cancel_host_name_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(edit) = &self.live_hosts.edit_name else {
            return false;
        };
        if edit.input.read(cx).is_composing() {
            return true;
        }
        self.live_hosts.edit_name = None;
        window.blur(cx);
        cx.notify();
        true
    }

    fn name_field(
        &self,
        host: &HostItem,
        field: Name,
        index: usize,
        large: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        if let Some(edit) = &self.live_hosts.edit_name
            && edit.id == host.id
            && edit.field == field
        {
            return styled_input(t, &edit.input, false, false)
                .w(px(if large { 244. } else { 178. }))
                .min_w_0();
        }
        let device = field == Name::Device;
        let editable = host.online && host.generation.is_some() && !self.live_hosts.is_busy();
        let label = t
            .setting(if device {
                "hosts.add.nameLabel"
            } else {
                "hosts.rename.host"
            })
            .replace("{{name}}", &host.name);
        let mut base = row()
            .min_w_0()
            .gap(px(5.))
            .when(device, |el| {
                el.w(px(210.))
                    .h(px(32.))
                    .px(px(9.))
                    .rounded(px(8.))
                    .bg(t.c("shell-card"))
                    .border(px(0.5))
                    .border_color(t.c("border-subtle"))
            })
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(if large { t.ui + 10. } else { t.ui }))
                    .text_color(t.c("shell-strong"))
                    .font_weight(if device {
                        FontWeight::NORMAL
                    } else {
                        FontWeight::MEDIUM
                    })
                    .child(field.value(host).to_owned()),
            );
        if editable {
            let target = host.id.clone();
            base = base.child(
                button(t, (field.action(), index), &label)
                    .size(px(22.))
                    .rounded(px(5.))
                    .justify_center()
                    .hover(|el| el.bg(t.c("shell-hover")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.begin_host_name_edit(&target, field, window, cx);
                    }))
                    .child(icon("Edit02Icon", 13., t.c("shell-faint"))),
            );
        }
        base.when(device && !editable, |el| el.opacity(0.5))
    }

    pub(super) fn computer_row(
        &self,
        index: usize,
        host: &HostItem,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let id = host.id.clone();
        let info = col()
            .flex_1()
            .min_w_0()
            .gap(px(2.))
            .child(
                row()
                    .gap(px(6.))
                    .child(self.name_field(host, Name::Host, index, false, cx))
                    .when_some(host.via.as_deref(), |el, via| {
                        el.child(status_pill(t, PillTone::Neutral, &via_label(t, via)))
                    }),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(t.ui - 1.))
                    .line_height(px(16.))
                    .text_color(t.c("shell-muted"))
                    .child(host_meta(t, host, false)),
            );
        let content = row()
            .flex_1()
            .min_w_0()
            .gap(px(10.))
            .child(tile(t, host, false))
            .child(info);
        let editing = self
            .live_hosts
            .edit_name
            .as_ref()
            .is_some_and(|e| e.id == id);
        #[cfg(feature = "visual-tests")]
        let shell = crate::ui::test_target(row(), &format!("computer-row-{index}"));
        #[cfg(not(feature = "visual-tests"))]
        let shell = row();
        let content = shell.child(
            button(t, ("computer-item", index), &host.name)
                .w_full()
                .min_h(px(60.))
                .py(px(10.))
                .pl(px(16.))
                .pr(px(12.))
                .gap(px(12.))
                .hover(|el| el.bg(t.c("shell-hover")))
                .border_t(px(0.5))
                .border_color(t.c("border-subtle"))
                .when(!editing, |el| {
                    el.on_click(cx.listener(move |this, _, _, cx| {
                        this.settings.open_section(SectionId::Hosts);
                        this.settings.subpage = Some(SubPage::HostDetail(id.clone()));
                        this.ensure_remote_devices_loaded(&id, cx);
                        cx.notify();
                    }))
                })
                .child(content)
                .child(state(t, host))
                .child(icon("ArrowRight01Icon", 15., t.c("shell-faint"))),
        );
        content.w_full()
    }

    pub(crate) fn render_computer_detail(&self, id: &str, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let narrow = self.settings.narrow_page;
        let rows = self.settings.row_state();
        let busy = self.live_hosts.is_busy();
        let mut page = col().child(row().child(ghost_btn(
            t,
            "host-detail-back",
            t.setting("sections.hosts"),
            cx,
            |this, _, cx| {
                this.live_hosts.confirm_remove = None;
                this.close_remote_host_pair(cx);
                this.settings.open_section(SectionId::Hosts);
                cx.notify();
            },
        )));
        let Some(snapshot) = &self.live_hosts.snapshot else {
            return page;
        };
        let Some(host) = snapshot.host(id) else {
            return page.child(group_note(t, t.setting("hosts.page.gone")));
        };
        let label = |key: &'static str| t.setting(key).replace("{{name}}", &host.name);
        page = page.child(
            row()
                .mt(px(10.))
                .gap(px(12.))
                .child(tile(t, host, true))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(4.))
                        .child(self.name_field(host, Name::Host, 0, true, cx))
                        .child(
                            div()
                                .text_color(t.c("shell-muted"))
                                .text_size(px(t.ui))
                                .child(host_meta(t, host, true)),
                        ),
                )
                .child(state(t, host)),
        );
        if let Some(err) = &self.live_hosts.last_error {
            page = page.child(render_error_banner(t, narrow, err, busy, cx));
        }
        if let Some(wsl_section) = self.render_wsl_detail_section(host, cx) {
            page = page.child(wsl_section);
        } else if host.is_ssh {
            page = page.child(self.render_ssh_host_section(host, cx));
        } else {
            let description = host
                .routes
                .as_ref()
                .map(|r| r.active_route(t))
                .or_else(|| host.via.as_deref().map(|via| via_label(t, via)))
                .unwrap_or_else(|| t.setting("hosts.page.notConnected").to_owned());
            let host_id = host.id.clone();
            let end = if !host.online && !busy && !host.is_removed() {
                secondary_btn(
                    t,
                    "computer-reconnect",
                    t.setting(if host.disconnected {
                        "remote.topology.disconnect.reconnect"
                    } else {
                        "hosts.page.ssh.reconnect"
                    }),
                    Some("RefreshIcon"),
                    cx,
                    move |this, _, cx| this.reconnect_live_host(host_id.clone(), cx),
                )
                .into_any_element()
            } else if host.online && !busy {
                let disconnect_id = host.id.clone();
                row()
                    .gap(px(8.))
                    .child(state(t, host))
                    .child(danger_btn(
                        t,
                        "computer-disconnect",
                        t.setting("remote.topology.disconnect.button"),
                        false,
                        cx,
                        move |this, window, cx| {
                            this.stage_disconnect_live_host(disconnect_id.clone(), None, window, cx)
                        },
                    ))
                    .into_any_element()
            } else {
                state(t, host).into_any_element()
            };
            let connection = card(t, false).child(setting_row(
                t,
                "host-route",
                rows,
                true,
                t.setting("hosts.page.route"),
                Some(&description),
                end,
            ));
            let target = if host.direct_addresses.is_empty() {
                t.setting("hosts.page.noAddresses").to_owned()
            } else {
                host.direct_addresses.join(" · ")
            };
            let hint = if host.disconnected {
                t.setting("remote.topology.disconnect.computerDone")
                    .to_owned()
            } else {
                label("hosts.page.addressesNote")
            };
            page = page
                .child(first_group_head(
                    t,
                    t.setting("hosts.page.connection"),
                    None,
                    None,
                    None,
                ))
                .child(self.computer_connection(connection, host, &target, cx))
                .child(group_note(t, &hint));
        }
        page = page
            .child(group_head(t, &label("hosts.page.self"), None, None, None))
            .child(card(t, false).child(setting_row(
                t,
                "host-device-name",
                rows,
                true,
                t.setting("hosts.page.name"),
                Some(&label(if host.online {
                    "hosts.page.nameDescription"
                } else {
                    "hosts.page.nameOffline"
                })),
                self.name_field(host, Name::Device, 0, false, cx),
            )));
        {
            let sessions = host.id.clone();
            let desktop = host.id.clone();
            let settings = host.id.clone();
            let online = host.online;
            let actions = row()
                .flex_wrap()
                .gap(px(6.))
                .when(online, |el| {
                    el.child(secondary_btn(
                        t,
                        "computer-sessions",
                        t.tr("Sessions", "远程会话"),
                        Some("BubbleChatIcon"),
                        cx,
                        move |this, window, cx| {
                            this.open_live_host_sessions(sessions.clone(), window, cx)
                        },
                    ))
                })
                .child(
                    secondary_btn(
                        t,
                        "computer-desktop",
                        t.tr("Remote desktop", "远程桌面"),
                        Some("ComputerIcon"),
                        cx,
                        move |this, window, cx| {
                            if online {
                                this.open_live_host_remote_desktop(desktop.clone(), window, cx)
                            }
                        },
                    )
                    .when(!online, |d| d.opacity(0.5).cursor_default()),
                );
            page = page.child(
                card(t, false)
                    .mt(px(36.))
                    .child(setting_row(
                        t,
                        "host-open",
                        rows,
                        true,
                        t.setting("sections.remote"),
                        None,
                        actions,
                    ))
                    .child(self.computer_files(host, cx))
                    .child(setting_row(
                        t,
                        "host-settings",
                        rows,
                        false,
                        &label("hosts.page.settings.name"),
                        Some(&label("hosts.page.settings.description")),
                        secondary_btn(
                            t,
                            "computer-settings",
                            &label("hosts.page.settings.open"),
                            None,
                            cx,
                            move |this, window, cx| {
                                if online {
                                    this.choose_settings_host(Some(&settings), window, cx);
                                }
                            },
                        )
                        .when(!online, |d| d.opacity(0.5).cursor_default()),
                    )),
            );
        }
        if let Some(pair_section) = self.render_remote_pair_section(host, cx) {
            page = page.child(pair_section);
        }
        if let Some(devices_section) = self.render_remote_devices_section(host, cx) {
            page = page.child(devices_section);
        }
        if host.stop_reason == Some(StopReason::Removed) {
            let add = secondary_btn(
                t,
                "host-add-again",
                t.setting("hosts.page.removed.action"),
                None,
                cx,
                |this, window, cx| {
                    this.settings.open_section(SectionId::Hosts);
                    this.open_add_computer(window, cx);
                },
            );
            page = page.child(row().mt(px(12.)).child(add));
        }
        let target = host.id.clone();
        let remove = danger_btn(
            t,
            "computer-remove",
            t.setting("hosts.page.remove.button"),
            false,
            cx,
            move |this, _, cx| this.stage_remove_live_host(target.clone(), cx),
        );
        page = page
            .child(group_head(
                t,
                t.setting("hosts.page.remove.name"),
                None,
                None,
                None,
            ))
            .child(card(t, false).child(setting_row(
                t,
                "host-remove",
                rows,
                true,
                t.setting("hosts.page.remove.name"),
                Some(&label("hosts.page.remove.description")),
                remove,
            )));
        if let Some(error) = self.ssh_remove_error(host) {
            page = page.child(error);
        }
        if let Some(confirm) = &self.live_hosts.confirm_remove
            && confirm.host_id == host.id
            && confirm.still_valid_for(snapshot)
        {
            if host.is_ssh && !host.is_removed() {
                page = page.child(self.ssh_remove_options(host, cx));
            }
            page = page.child(render_remove_confirm_banner(
                t,
                narrow,
                busy || self.live_hosts.ssh.checking_work(),
                confirm,
                self.live_hosts.ssh.uninstall,
                cx,
            ));
        }
        page
    }
}
