use super::workspaces::{
    ONLINE_HOSTS_FILTER, THIS_COMPUTER_HOST_ID, WorkspaceSelection, resolve_shown_host_ids,
    resolved_paired_members, workspace_filter_of,
};
use crate::{
    Workbench,
    actions::Overlay,
    ui::{col, icon, row},
};
use gpui::{Context, IntoElement, ParentElement, Styled, Window, div, prelude::*, px};
use serde_json::{Value, json};

impl Workbench {
    pub(crate) fn init_workspace_selection(&mut self) {
        self.set_workspace_select_handler(Self::activate_workspace);
        self.set_workspace_clear_handler(|app, _, cx| app.save_host_filter(None, cx));
    }

    fn activate_workspace(
        &mut self,
        selection: WorkspaceSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar.close_popups();
        if self.overlay == Some(Overlay::Settings) {
            self.close_settings(window, cx);
        }
        self.save_host_filter(Some(selection.filter), cx);
        if let Some(remote) = selection.default_host_id {
            self.open_workspace_target(remote, "sessions".into(), String::new(), window, cx);
        }
    }

    pub(crate) fn save_host_filter(&mut self, filter: Option<String>, cx: &mut Context<Self>) {
        if self.is_remote_workspace() || !self.services_ready() {
            return;
        }
        self.sync_active_workspace_filter(filter.clone(), cx);
        self.live_hosts.filter_save = self.send_service(
            "settings",
            0,
            json!({"action":"hostFilter","filter":filter}),
            cx,
        );
        if self.live_hosts.filter_save.is_none() {
            self.notice(
                self.theme
                    .tr("Could not save the computer filter.", "未能保存电脑筛选。"),
                cx,
            );
        }
    }

    pub(crate) fn receive_host_filter(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.live_hosts.filter_save != Some(token) {
            return false;
        }
        self.live_hosts.filter_save = None;
        if !matches!(result, Ok(reply) if reply["action"] == "hostFilter") {
            self.notice(
                self.theme
                    .tr("Could not save the computer filter.", "未能保存电脑筛选。"),
                cx,
            );
        }
        true
    }

    pub(crate) fn sync_workspace_scope(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_remote_workspace() {
            self.follow_workspace_target(window, cx);
            return;
        }
        if self.native_host()
            && !self.sidebar.is_host_popup_open()
            && self.live_hosts.workspaces.active_filter.is_none()
        {
            return;
        }
        self.load_live_hosts(cx);
        let _ = self.prepare_workspace_index("sessions", "", cx);
        if self
            .live_hosts
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| !snapshot.hosts.is_empty())
            || self.live_hosts.workspaces.active_filter.is_some()
            || self.sidebar.is_host_popup_open()
        {
            self.load_host_workspaces(cx);
        }
    }

    pub(crate) fn only_this_computer(&self) -> bool {
        self.live_hosts.workspaces.active_filter.as_deref() == Some(THIS_COMPUTER_HOST_ID)
            || self
                .live_hosts
                .snapshot
                .as_ref()
                .is_none_or(|s| s.hosts.is_empty())
    }

    pub(crate) fn workspace_includes_local(&self) -> bool {
        if self.is_remote_workspace() || self.only_this_computer() {
            return true;
        }
        let state = &self.live_hosts.workspaces;
        let ids: Vec<_> = self
            .paired_workspace_hosts()
            .into_iter()
            .map(|h| (!h.is_self).then_some(h.id))
            .collect();
        // The local computer always belongs to the online-only filter.
        resolve_shown_host_ids(
            &ids,
            &Default::default(),
            state.active_filter.as_deref(),
            state.workspaces(),
        )
        .contains(&None)
    }

    pub(crate) fn select_this_computer(&mut self, cx: &mut Context<Self>) {
        if !self.only_this_computer() {
            self.save_host_filter(Some(THIS_COMPUTER_HOST_ID.into()), cx);
        }
        cx.notify();
    }

    pub(crate) fn workspace_switcher_label(&self) -> String {
        if self.is_remote_workspace() || self.only_this_computer() {
            return self.current_computer_label();
        }
        if let Some(active) = self.active_host_workspace() {
            return active.name.clone();
        }
        let t = self.theme;
        if let Some(filter) = self.live_hosts.workspaces.active_filter.as_deref() {
            if filter == ONLINE_HOSTS_FILTER {
                return t.tr("Online computers", "在线电脑").to_owned();
            }
            if let Some(host) = self
                .paired_workspace_hosts()
                .iter()
                .find(|h| h.id == filter)
            {
                return host.name.clone();
            }
        }
        t.tr("All computers", "全部电脑").to_owned()
    }

    pub(crate) fn workspace_switcher_items(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if self.is_remote_workspace() || !self.services_ready() {
            return None;
        }
        let t = self.theme;
        let paired = self.paired_workspace_hosts();
        let state = &self.live_hosts.workspaces;
        let filter = state.active_filter.as_deref();
        let mut list = col()
            .id("workspace-switcher")
            .max_h(px(292.))
            .overflow_y_scroll()
            .w_full();
        let button =
            |id: &'static str, i: usize, name: String, glyph: &'static str, selected: bool| {
                row()
                    .id((id, i))
                    .w_full()
                    .h(px(31.))
                    .flex_shrink_0()
                    .px(px(8.))
                    .gap(px(8.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .when(selected, |d| d.bg(t.c("shell-select")))
                    .hover(|d| d.bg(t.c("shell-hover")))
                    .focus_visible(|d| d.bg(t.c("control-on-tint")))
                    .child(icon(glyph, 15., t.c("shell-muted")))
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .when(selected, |d| {
                        d.child(icon("Tick02Icon", 14., t.c("control-on")))
                    })
            };
        if paired.len() > 1 {
            for (i, (key, label)) in [
                (None, t.tr("All computers", "全部电脑")),
                (
                    Some(ONLINE_HOSTS_FILTER),
                    t.tr("Online computers", "在线电脑"),
                ),
            ]
            .into_iter()
            .enumerate()
            {
                list = list.child(
                    button(
                        "host-group",
                        i,
                        label.to_owned(),
                        "ComputerIcon",
                        key == filter,
                    )
                    .on_click(cx.listener(move |app, _, _, cx| {
                        app.sidebar.close_popups();
                        app.save_host_filter(key.map(str::to_owned), cx);
                    })),
                );
            }
            for (i, host) in paired.iter().filter(|h| !h.is_self).enumerate() {
                let id = host.id.clone();
                let mut label = host.name.clone();
                if host.offline {
                    label.push_str(t.tr(" · Offline", " · 离线"));
                }
                list = list.child(
                    button(
                        "paired-host",
                        i,
                        label,
                        "ComputerIcon",
                        filter == Some(&host.id),
                    )
                    .on_click(cx.listener(move |app, _, window, cx| {
                        app.sidebar.close_popups();
                        app.save_host_filter(Some(id.clone()), cx);
                        app.open_workspace_target(
                            id.clone(),
                            "sessions".into(),
                            String::new(),
                            window,
                            cx,
                        );
                    })),
                );
            }
        }
        let heading = div()
            .px(px(8.))
            .py(px(5.))
            .text_size(px(11.5))
            .text_color(t.c("shell-faint"))
            .child(t.tr("Workspaces", "工作区"));
        list = list.child(heading);
        if state.failed || self.live_hosts.failed {
            list = list.child(
                button(
                    "host-retry",
                    0,
                    t.tr("Retry", "重试").into(),
                    "RefreshIcon",
                    false,
                )
                .on_click(cx.listener(|app, _, _, cx| {
                    app.refresh_live_hosts(cx);
                    app.refresh_host_workspaces(cx);
                })),
            );
        } else if !state.is_loaded() {
            list = list.child(
                div()
                    .px(px(8.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("Loading…", "加载中…")),
            );
        }
        for (i, ws) in state.workspaces().iter().enumerate() {
            let id = ws.id.clone();
            let members = resolved_paired_members(ws, &paired);
            let key = workspace_filter_of(&id);
            let label = format!("{} · {}", ws.name, members.len());
            list = list.child(
                button(
                    "switch-workspace",
                    i,
                    label,
                    "Folder01Icon",
                    filter == Some(key.as_str()),
                )
                .on_click(cx.listener(move |app, _, window, cx| {
                    app.sidebar.close_popups();
                    if !app.open_host_workspace(&id, window, cx) {
                        app.open_host_workspaces_settings(window, cx);
                    }
                })),
            );
        }
        list = list
            .child(
                button(
                    "new-workspace",
                    0,
                    t.tr("New workspace…", "新建工作区…").into(),
                    "Add01Icon",
                    false,
                )
                .on_click(cx.listener(|app, _, window, cx| {
                    app.sidebar.close_popups();
                    app.open_new_host_workspace_settings(window, cx);
                })),
            )
            .child(
                button(
                    "manage-workspaces",
                    0,
                    t.tr("Manage workspaces", "管理工作区").into(),
                    "Settings01Icon",
                    false,
                )
                .on_click(cx.listener(|app, _, window, cx| {
                    app.sidebar.close_popups();
                    app.open_host_workspaces_settings(window, cx);
                })),
            );
        Some(list.into_any_element())
    }
}
