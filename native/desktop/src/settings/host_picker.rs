//! The selector scopes only the middle section of the navigation. Client and
//! application settings always stay with the window that opened the dialog.
use super::{HOST_SECTIONS, SectionId, controls, host_os_mark, host_scope::Scope, select};
use crate::{
    Workbench,
    hosts_live::{HostConnState, HostItem, RelayProblem, StopReason, platform_icon, via_label},
    ui::{Theme, col, icon, row},
};
use gpui::{Context, Div, FocusHandle, FontWeight, Stateful, Window, div, prelude::*, px};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ComputerName {
    #[default]
    ThisComputer,
    SystemName,
}

fn local_name<'a>(
    preference: ComputerName,
    custom: Option<&'a str>,
    system: &'a str,
    fallback: &'a str,
) -> &'a str {
    if let Some(custom) = custom.map(str::trim).filter(|name| !name.is_empty()) {
        return custom;
    }
    if preference == ComputerName::SystemName && !system.trim().is_empty() {
        return system.trim();
    }
    fallback
}

fn target_section(section: SectionId) -> SectionId {
    if HOST_SECTIONS.contains(&section) {
        section
    } else {
        SectionId::Agents
    }
}

fn reachable(state: HostConnState) -> bool {
    matches!(state, HostConnState::Online | HostConnState::Connecting)
}

fn connection_label(t: Theme, host: &HostItem) -> String {
    match host.state {
        HostConnState::Online => {
            let via = if host.is_ssh {
                "ssh"
            } else {
                host.via.as_deref().unwrap_or("direct")
            };
            return format!(
                "{} · {}",
                t.setting("hosts.state.online"),
                via_label(t, via)
            );
        }
        HostConnState::Connecting => t.setting("hosts.state.connecting"),
        HostConnState::Stopped => match host.stop_reason {
            Some(StopReason::Removed) => t.setting("hosts.state.removed"),
            Some(StopReason::OtherAccount) => t.setting("hosts.state.other_account"),
            Some(StopReason::UpdateHost) => t.setting("hosts.state.update_host"),
            Some(StopReason::UpdateClient) => t.setting("hosts.state.update_client"),
            None => t.setting("hosts.state.offline"),
        },
        HostConnState::Offline => match host.relay_problem {
            Some(RelayProblem::SignedOut) => t.setting("hosts.state.relay.signed_out"),
            Some(RelayProblem::WrongAccount) => t.setting("hosts.state.relay.wrong_account"),
            Some(RelayProblem::Unreachable) => t.setting("hosts.state.relay.unreachable"),
            _ => t.setting("hosts.state.offline"),
        },
    }
    .into()
}

fn host_option(
    t: Theme,
    index: usize,
    label: String,
    hint: &str,
    mark: Option<&'static str>,
    selected: bool,
    enabled: bool,
) -> Stateful<Div> {
    row()
        .id(("settings-host", index))
        .role(gpui::Role::MenuItem)
        .aria_label(label.clone())
        .when(!hint.is_empty(), |el| el.aria_description(hint.to_owned()))
        .aria_selected(selected)
        .gap(px(8.))
        .min_h(px(36.))
        .py(px(6.))
        .px(px(8.))
        .rounded(px(7.))
        .when(enabled, |el| {
            el.cursor_pointer().hover(|s| s.bg(t.c("shell-hover")))
        })
        .when(!enabled, |el| el.opacity(0.45))
        .when_some(mark, |el, mark| el.child(icon(mark, 16., t.c("shell-row"))))
        .child(
            col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_size(px(t.ui))
                        .line_height(px(18. * t.ui_scale()))
                        .text_color(t.c("shell-ink"))
                        .truncate()
                        .child(label),
                )
                .when(!hint.is_empty(), |el| {
                    el.child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .line_height(px(16. * t.ui_scale()))
                            .text_color(t.c("shell-muted"))
                            .truncate()
                            .child(hint.to_string()),
                    )
                }),
        )
        .when(selected, |el| {
            el.child(icon("Tick02Icon", 14., t.c("control-on")))
        })
}

impl Workbench {
    fn local_custom_name(&self) -> Option<&str> {
        // Hosting updates are returned on their own service before a new
        // general-settings snapshot is due. Never revive a cleared name.
        if let Some(current) = &self.live_hosts.incoming.snapshot {
            return current.named.then_some(current.name.as_str());
        }
        self.settings.custom_host_name.as_deref()
    }

    pub(crate) fn current_computer_label(&self) -> String {
        if self.is_remote_workspace() {
            return self.sidebar.host_name.clone();
        }
        local_name(
            self.settings.this_computer_name,
            self.local_custom_name(),
            &self.sidebar.host_name,
            self.theme.setting("hostPicker.selfUnnamed"),
        )
        .to_owned()
    }

    pub(crate) fn computer_name_choice(&self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let system = if self.live.is_some() && !self.sidebar.host_name.is_empty() {
            &self.sidebar.host_name
        } else {
            t.setting("hosts.naming.systemName")
        };
        controls::segment_track::<true, _>(
            t,
            "seg-remote-self-name",
            self.settings.this_computer_name,
            &[
                (
                    ComputerName::ThisComputer,
                    t.setting("hosts.naming.thisComputer"),
                ),
                (ComputerName::SystemName, system),
            ],
            |_| self.local_custom_name().is_none(),
            cx,
            |this, choice, _, cx| {
                this.settings.this_computer_name = choice;
                cx.notify();
            },
        )
    }

    pub(crate) fn choose_settings_host(
        &mut self,
        id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let scope = if let Some(id) = id {
            let Some(host) = self
                .live_hosts
                .snapshot
                .as_ref()
                .and_then(|s| s.host(id))
                .filter(|host| reachable(host.state))
            else {
                self.settings.host_picker_open = false;
                self.settings.select_anchor.restore_focus(window, cx);
                cx.notify();
                return;
            };
            Some(Scope::new(host))
        } else {
            None
        };
        self.commit_live_settings_inputs(window, cx);
        self.live_ssh.close_page();
        self.leave_settings_archives(cx);
        self.close_catalog_editors(None, window, cx);
        self.dismiss_hosting_pair(cx);
        self.settings.host_scope = scope;
        self.settings
            .open_section(target_section(self.settings.section));
        self.settings.select_anchor.restore_focus(window, cx);
        cx.notify();
    }

    pub(crate) fn leave_settings_host(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.host_scope = None;
        self.settings.host_picker_open = false;
        self.settings.open_menu = None;
        if self.live_hosts.add_open {
            self.toggle_live_hosts_add(window, cx);
        }
    }

    fn host_options(&self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let snapshot = self.live_hosts.snapshot.as_ref();
        let mut hosts: Vec<_> = snapshot.into_iter().flat_map(|s| &s.hosts).collect();
        hosts.sort_by_cached_key(|host| host.name.to_lowercase());
        let ready = self.live.is_some() && !self.is_remote_workspace();
        let local = if ready {
            self.local_custom_name()
                .unwrap_or(&self.sidebar.host_name)
                .to_owned()
        } else {
            self.current_computer_label()
        };
        let target = self.settings.host_scope.as_ref().map(|s| s.id.as_str());
        let mut options = vec![
            host_option(
                t,
                0,
                local,
                t.setting("hostPicker.selfUnnamed"),
                ready.then_some(host_os_mark()),
                target.is_none(),
                true,
            )
            .on_click(cx.listener(|app, _, window, cx| app.choose_settings_host(None, window, cx))),
        ];
        let mut selectable = vec![true];
        let mut selected = 0;
        for host in hosts {
            let checked = target == Some(host.id.as_str());
            let id = host.id.clone();
            let enabled = reachable(host.state);
            selectable.push(enabled);
            let option = host_option(
                t,
                options.len(),
                host.name.clone(),
                &connection_label(t, host),
                Some(platform_icon(&host.platform)),
                checked,
                enabled,
            );
            if checked {
                selected = options.len();
            }
            options.push(option.when(enabled, |o| {
                o.on_click(cx.listener(move |app, _, window, cx| {
                    app.choose_settings_host(Some(&id), window, cx)
                }))
            }));
        }
        let can_add =
            snapshot.is_none_or(|s| !s.identity.key_failed) && !self.is_remote_workspace();
        let add = host_option(
            t,
            options.len(),
            t.setting("hosts.add.button").into(),
            "",
            Some("Add01Icon"),
            false,
            can_add,
        )
        .border_t(px(0.5))
        .border_color(t.c("border-subtle"))
        .when(can_add, |el| {
            el.on_click(cx.listener(|app, _, window, cx| {
                app.settings.host_picker_open = false;
                app.settings.select_anchor.restore_focus(window, cx);
                app.open_add_computer(window, cx);
            }))
        });
        options.push(add);
        selectable.push(can_add);
        select::choices(
            t,
            "settings-host-options",
            options,
            selected,
            selectable,
            cx,
        )
    }

    pub(super) fn settings_host_picker(&self, focus: &FocusHandle, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let open = self.settings.host_picker_open;
        let selected = self.settings.host_scope.as_ref();
        let remote =
            selected.and_then(|target| self.live_hosts.snapshot.as_ref()?.host(&target.id));
        let label = remote
            .map(|host| host.name.clone())
            .or_else(|| selected.map(|s| s.name.clone()))
            .unwrap_or_else(|| self.current_computer_label());
        let mark = remote
            .map(|host| platform_icon(&host.platform))
            .or_else(|| selected.map(|s| s.mark))
            .or_else(|| self.live.is_some().then_some(host_os_mark()));
        let button = select::trigger(
            controls::select_button(t, select::HOST_PICKER, t.setting("hostPicker.label"), open)
                .track_focus(focus)
                .w_full()
                .min_w_0()
                .shadow(controls::card_shadows(t, open)),
            select::HOST_PICKER,
            open,
            cx,
        )
        .child(
            row()
                .flex_1()
                .min_w_0()
                .gap(px(8.))
                .when_some(mark, |el, mark| {
                    el.child(
                        row()
                            .w(px(16.))
                            .h(px(16.))
                            .flex_shrink_0()
                            .justify_center()
                            .child(icon(mark, 14., t.c("shell-muted"))),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(t.ui))
                        .font_weight(FontWeight::NORMAL)
                        .text_color(t.c("shell-ink"))
                        .child(label),
                ),
        )
        .child(icon("ArrowDown01Icon", 14., t.c("shell-faint")));
        col()
            .flex_shrink_0()
            .mt(px(6.))
            .border_t(px(0.5))
            .border_color(t.c("border-subtle"))
            .pt(px(19.5))
            .pb(px(6.))
            .gap(px(6.))
            .child(
                div()
                    .px(px(6.))
                    .text_size(px(t.ui - 1.))
                    .line_height(px(16. * t.ui_scale()))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-faint"))
                    .child(t.setting("hostPicker.label")),
            )
            .child(button)
            .when(open, |el| el.child(self.host_options(cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_computer_name_wins_until_cleared() {
        assert_eq!(
            local_name(ComputerName::ThisComputer, None, "PC", "Local"),
            "Local"
        );
        assert_eq!(
            local_name(ComputerName::SystemName, None, "PC", "Local"),
            "PC"
        );
        assert_eq!(
            local_name(ComputerName::SystemName, Some(" My PC "), "PC", "Local"),
            "My PC"
        );
        assert_eq!(
            local_name(ComputerName::ThisComputer, Some(" My PC "), "PC", "Local"),
            "My PC"
        );
        assert_eq!(
            local_name(ComputerName::SystemName, Some("  "), " ", "Local"),
            "Local"
        );
        assert_eq!(
            serde_json::to_string(&ComputerName::ThisComputer).unwrap(),
            r#""thisComputer""#
        );
    }
    #[test]
    fn host_switch_keeps_only_a_host_section() {
        for section in HOST_SECTIONS {
            assert_eq!(target_section(*section), *section);
        }
        for section in super::super::CLIENT_SECTIONS
            .iter()
            .chain(super::super::APP_SECTIONS)
        {
            assert_eq!(target_section(*section), SectionId::Agents);
        }
        assert!(reachable(HostConnState::Connecting));
        assert!(reachable(HostConnState::Online));
        assert!(!reachable(HostConnState::Offline));
        assert!(!reachable(HostConnState::Stopped));
    }
}
