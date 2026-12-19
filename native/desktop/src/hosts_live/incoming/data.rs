//! File and tunnel controls for the local hosting service.
use super::{PendingKind, Snapshot};
use crate::{
    Workbench,
    artifacts_live::format_bytes_short,
    settings::controls::{
        card, group_head, inline_select_menu, primary_btn, secondary_btn, select_trigger,
        setting_block_row, setting_row, switch_btn,
    },
    ui::{col, row},
};
use gpui::{AnyElement, Context, Div, PathPromptOptions, SharedString, div, prelude::*, px};
use serde::Deserialize;
use serde_json::json;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
struct FileOffer {
    id: u64,
    name: String,
    filename: String,
    size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
struct Received {
    filename: String,
    device: String,
    size: u64,
    time: i64,
    verified: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
struct Tunnel {
    device: String,
    port: u16,
    via: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
struct LocalPort {
    port: u16,
    process: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(in crate::hosts_live) struct TransferStatus {
    ports: Option<Vec<LocalPort>>,
    directory: String,
    free: Option<u64>,
    pending: Option<FileOffer>,
    recent: Option<Received>,
    active: Vec<Tunnel>,
}

impl TransferStatus {
    pub(super) fn has_recent(&self) -> bool {
        self.recent.is_some()
    }
    pub(super) fn preview() -> Self {
        Self {
            directory: "~/Downloads/Kettu Drop".into(),
            free: None,
            pending: None,
            recent: None,
            active: Vec::new(),
            ports: None,
        }
    }
}

fn presets(current: u64) -> Vec<(u64, String)> {
    let mut sizes = [256, 512, 1024, 2048, 5120]
        .map(|mb| {
            let label = if mb >= 1024 {
                format!("{} GB", mb / 1024)
            } else {
                format!("{mb} MB")
            };
            (mb * 1024 * 1024, label)
        })
        .to_vec();
    if !sizes.iter().any(|(n, _)| *n == current) {
        sizes.push((current, format_bytes_short(current)));
    }
    sizes
}

impl Workbench {
    // Query once while this host is active. An explicit refresh is required
    // after a failed request or to see later changes to the listening ports.
    pub(super) fn ensure_hosting_ports(&mut self, cx: &mut Context<Self>) {
        let state = &self.live_hosts.incoming;
        if !state.ports_requested
            && state
                .snapshot
                .as_ref()
                .is_some_and(|s| s.enabled && s.allow_user_forwards && s.data.is_some())
        {
            self.refresh_hosting_ports(cx);
        }
    }

    fn refresh_hosting_ports(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() {
            return self.hosting_needs_service(cx);
        }
        if !self.services_ready()
            || self.is_remote_workspace()
            || self.settings.host_scope.is_some()
            || self.live_hosts.incoming.is_busy()
        {
            return;
        }
        self.live_hosts.incoming.ports_requested = true;
        self.request_hosting(
            json!({"action":"refreshPorts"}),
            PendingKind::Mutation(None),
            cx,
        );
    }

    fn choose_inbox(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() {
            return self.hosting_needs_service(cx);
        }
        if self.is_remote_workspace()
            || self.settings.host_scope.is_some()
            || self.live_hosts.incoming.is_busy()
        {
            return;
        }
        let Some(original) = self
            .live_hosts
            .incoming
            .snapshot
            .as_ref()
            .and_then(|s| s.data.as_ref())
            .map(|d| d.directory.clone())
        else {
            return;
        };
        let dialog = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let result = dialog.await;
            let _ = this.update(cx, |this, cx| {
                if this.is_remote_workspace() || this.settings.host_scope.is_some() {
                    return;
                }
                let state = &mut this.live_hosts.incoming;
                let Some(current) = state.snapshot.as_ref().and_then(|s| s.data.as_ref()) else {
                    return;
                };
                if matches!(result, Ok(Ok(None))) {
                    return;
                }
                if current.directory != original || state.is_busy() {
                    state.last_error = Some("conflict".into());
                } else if let Ok(Ok(Some(paths))) = result
                    && paths.len() == 1
                    && let Some(path) = paths[0].to_str()
                {
                    this.configure_hosting("inboxDir", json!(path), None, cx);
                } else {
                    state.last_error = Some("request_failed".into());
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn answer_file_offer(&mut self, id: u64, accept: bool, cx: &mut Context<Self>) {
        let state = &self.live_hosts.incoming;
        if self.is_remote_workspace()
            || state.is_busy()
            || state
                .snapshot
                .as_ref()
                .and_then(|s| s.data.as_ref()?.pending.as_ref())
                .is_none_or(|p| p.id != id)
        {
            return;
        }
        self.request_hosting(
            json!({"action":"answerInbox","requestId":id,"accept":accept}),
            PendingKind::Mutation(None),
            cx,
        );
    }

    pub(super) fn incoming_file_prompt(
        &self,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let state = &self.live_hosts.incoming;
        let data = state.snapshot.as_ref()?.data.as_ref()?;
        let offer = data.pending.as_ref()?;
        let id = offer.id;
        let t = self.theme;
        let prompt = col()
            .id("hosting-received-file")
            .occlude()
            .absolute()
            .right(px(18.))
            .bottom(px(24.))
            .w(px((width - 36.).clamp(220., 420.)))
            .rounded(px(12.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .shadow_lg()
            .p(px(16.))
            .gap(px(8.))
            .child(t.tr("Receive file?", "接收文件？"))
            .child(div().truncate().child(SharedString::new(&offer.filename)))
            .child(
                div()
                    .truncate()
                    .text_color(t.c("shell-muted"))
                    .child(format!(
                        "{} · {}",
                        offer.name,
                        format_bytes_short(offer.size)
                    )),
            )
            .child(
                div()
                    .truncate()
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::new(&data.directory)),
            )
            .when(!state.is_busy(), |el| {
                el.child(
                    row()
                        .gap(px(6.))
                        .justify_end()
                        .child(secondary_btn(
                            t,
                            "file-offer-decline",
                            t.tr("Decline", "拒绝"),
                            None,
                            cx,
                            move |app, _, cx| app.answer_file_offer(id, false, cx),
                        ))
                        .child(primary_btn(
                            t,
                            "file-offer-accept",
                            t.tr("Receive", "接收"),
                            None,
                            cx,
                            move |app, _, cx| app.answer_file_offer(id, true, cx),
                        )),
                )
            });
        Some(prompt.into_any_element())
    }

    pub(super) fn hosting_data_permissions(&self, s: &Snapshot, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let mut toggles = col().gap(px(6.));
        for (id, label, key, value) in [
            (
                "hosting-start-forwards",
                t.setting("remote.tunnels.toggle.name"),
                "allowUserForwards",
                s.allow_user_forwards,
            ),
            (
                "hosting-start-lan",
                t.setting("remote.tunnels.lan.name"),
                "allowLanForwards",
                s.allow_lan_forwards,
            ),
            (
                "hosting-start-inbox",
                t.setting("remote.inbox.confirm.name"),
                "inboxConfirm",
                s.inbox_confirm,
            ),
        ] {
            if key == "allowLanForwards" && !s.allow_user_forwards {
                continue;
            }
            toggles = toggles.child(
                row()
                    .justify_between()
                    .gap(px(10.))
                    .child(div().min_w_0().flex_1().child(label))
                    .child(
                        switch_btn(
                            t,
                            id,
                            value,
                            self.live_hosts.incoming.is_busy(),
                            cx,
                            move |app, _, cx| app.configure_hosting(key, json!(!value), None, cx),
                        )
                        .aria_label(label),
                    ),
            );
        }
        toggles
    }

    pub(super) fn render_hosted_data(&self, s: &Snapshot, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let rows = self.settings.row_state();
        let busy = self.live_hosts.incoming.is_busy();
        let Some(data) = s.data.as_ref() else {
            return col();
        };
        let allow = s.allow_user_forwards;
        let lan = s.allow_lan_forwards;
        let confirm = s.inbox_confirm;
        let mut tunnels = card(t, false).child(setting_row(
            t,
            "remote-user-forwards",
            rows,
            true,
            t.setting("remote.tunnels.toggle.name"),
            Some(t.setting("remote.tunnels.toggle.description")),
            switch_btn(t, "hosting-forward", allow, busy, cx, move |app, _, cx| {
                app.configure_hosting("allowUserForwards", json!(!allow), None, cx)
            })
            .aria_label(t.setting("remote.tunnels.toggle.name")),
        ));
        if allow {
            let active = if data.active.is_empty() {
                t.setting("remote.tunnels.active.empty").to_owned()
            } else {
                data.active
                    .iter()
                    .map(|entry| {
                        let via = if entry.via == "direct" {
                            t.setting("remote.tunnels.active.viaDirect")
                        } else {
                            t.setting("remote.tunnels.active.viaRelay")
                        };
                        format!("{} · {} · {}", entry.device, via, entry.port)
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let revision = s.revision;
            let disconnect=row().when(!data.active.is_empty() && !busy, |el|el.child(
                secondary_btn(t,"disconnect-tunnels",t.setting("remote.tunnels.active.disconnectAll"),None,cx,move|app,_,cx|{
                    app.request_hosting(json!({"action":"disconnectForwards","revision":revision,"confirmed":true}),PendingKind::Mutation(None),cx)
                })));
            tunnels = tunnels
                .child(setting_row(
                    t,
                    "remote-lan-forwards",
                    rows,
                    false,
                    t.setting("remote.tunnels.lan.name"),
                    Some(t.setting("remote.tunnels.lan.description")),
                    switch_btn(t, "hosting-lan", lan, busy, cx, move |app, _, cx| {
                        app.configure_hosting("allowLanForwards", json!(!lan), None, cx)
                    })
                    .aria_label(t.setting("remote.tunnels.lan.name")),
                ))
                .child(setting_row(
                    t,
                    "remote-forwards-active",
                    rows,
                    false,
                    t.setting("remote.tunnels.active.name"),
                    Some(&active),
                    disconnect,
                ));
            let refresh = secondary_btn(
                t,
                "refresh-tunnel-ports",
                t.setting("remote.tunnels.discovery.refresh"),
                Some("RefreshIcon"),
                cx,
                |app, _, cx| app.refresh_hosting_ports(cx),
            )
            .when(busy, |d| d.opacity(0.5).cursor_default());
            let mut ports = row().flex_wrap().gap(px(6.)).w_full();
            match data.ports.as_deref() {
                Some([]) => {
                    ports = ports.child(super::view::description(
                        t,
                        t.setting("remote.tunnels.discovery.empty"),
                    ))
                }
                Some(entries) => {
                    for entry in entries {
                        ports = ports.child(
                            row()
                                .px(px(8.))
                                .py(px(4.))
                                .gap(px(6.))
                                .rounded(px(6.))
                                .bg(t.c("bg-subtle"))
                                .border_1()
                                .border_color(t.c("border-subtle"))
                                .text_size(px(t.ui - 1.))
                                .child(
                                    div()
                                        .font_family("JetBrains Mono")
                                        .child(format!(":{}", entry.port)),
                                )
                                .when_some(entry.process.as_ref(), |el, name| {
                                    el.child(
                                        div()
                                            .max_w(px(152.))
                                            .truncate()
                                            .text_color(t.c("shell-muted"))
                                            .child(name.clone()),
                                    )
                                }),
                        );
                    }
                }
                None => {
                    ports = ports.child(super::view::description(
                        t,
                        if self.live.is_none() {
                            t.tr(
                                "Connect to the local service to see ports.",
                                "连接本机服务后即可查看端口。",
                            )
                        } else if self.live_hosts.incoming.last_error.is_some() {
                            t.tr(
                                "Unable to list ports. Refresh to try again.",
                                "无法读取端口列表，请刷新重试。",
                            )
                        } else {
                            t.tr("Checking…", "正在检查…")
                        },
                    ))
                }
            }
            tunnels = tunnels.child(setting_block_row(
                t,
                ("remote-forwards-discovery", rows, false),
                (
                    t.setting("remote.tunnels.discovery.name"),
                    Some(t.setting("remote.tunnels.discovery.description")),
                ),
                Some(refresh.into_any_element()),
                ports,
            ));
        }
        let dir = if let Some(bytes) = data.free {
            format!(
                "{}\n{}",
                data.directory,
                t.setting("remote.inbox.dir.freeSpace")
                    .replace("{{size}}", &format_bytes_short(bytes))
            )
        } else {
            data.directory.clone()
        };
        let opts = presets(s.inbox_min_free);
        let current = opts
            .iter()
            .find(|p| p.0 == s.inbox_min_free)
            .expect("custom value is a choice");
        let menu = self.settings.open_menu;
        let path_buttons = row()
            .gap(px(6.))
            .when(s.inbox_custom_dir && !busy, |el| {
                el.child(secondary_btn(
                    t,
                    "inbox-reset",
                    t.tr("Reset", "重置"),
                    None,
                    cx,
                    |app, _, cx| app.configure_hosting("inboxDir", json!(null), None, cx),
                ))
            })
            .child(secondary_btn(
                t,
                "inbox-pick",
                t.setting("remote.inbox.dir.change"),
                None,
                cx,
                |app, _, cx| app.choose_inbox(cx),
            ));
        let mut inbox = card(t, false)
            .child(setting_row(
                t,
                "remote-inbox-dir",
                rows,
                true,
                t.setting("remote.inbox.dir.name"),
                Some(&dir),
                path_buttons,
            ))
            .child(setting_row(
                t,
                "remote-inbox-confirm",
                rows,
                false,
                t.setting("remote.inbox.confirm.name"),
                Some(t.setting("remote.inbox.confirm.description")),
                switch_btn(
                    t,
                    "hosting-inbox-confirm",
                    confirm,
                    busy,
                    cx,
                    move |app, _, cx| {
                        app.configure_hosting("inboxConfirm", json!(!confirm), None, cx)
                    },
                )
                .aria_label(t.setting("remote.inbox.confirm.name")),
            ))
            .child(setting_row(
                t,
                "remote-inbox-min-free",
                rows,
                false,
                t.setting("remote.inbox.minFree.name"),
                Some(t.setting("remote.inbox.minFree.description")),
                select_trigger(t, "menu-inbox-free", menu, None, &current.1, cx),
            ))
            .when(menu == Some("menu-inbox-free"), |el| {
                el.child(inline_select_menu(
                    t,
                    "menu-inbox-free-opt",
                    current.0,
                    &opts
                        .iter()
                        .map(|(v, name)| (*v, name.as_str(), None))
                        .collect::<Vec<_>>(),
                    cx,
                    |app, val, _, cx| app.configure_hosting("inboxMinFree", json!(val), None, cx),
                ))
            });
        if let Some(file) = &data.recent {
            let folder = std::path::PathBuf::from(&data.directory);
            let mut details = vec![
                file.filename.clone(),
                format_bytes_short(file.size),
                t.setting("remote.inbox.recent.fromDevice")
                    .replace("{{device}}", &file.device),
            ];
            details.push(crate::usage_live::format_relative_ago(
                file.time,
                super::now_unix_ms(),
                t,
            ));
            if file.verified {
                details.push(t.setting("remote.inbox.recent.verified").to_owned());
            }
            inbox = inbox.child(setting_row(
                t,
                "remote-inbox-recent",
                rows,
                false,
                t.setting("remote.inbox.recent.name"),
                Some(&details.join(" · ")),
                secondary_btn(
                    t,
                    "open-inbox",
                    t.setting("remote.inbox.recent.openDir"),
                    Some("Folder01Icon"),
                    cx,
                    move |_, _, cx| cx.open_with_system(&folder),
                ),
            ));
        }
        col()
            .child(group_head(
                t,
                t.setting("remote.tunnels.group"),
                None,
                None,
                Some(t.setting("remote.tunnels.description")),
            ))
            .child(tunnels)
            .child(group_head(
                t,
                t.setting("remote.inbox.group"),
                None,
                None,
                Some(t.setting("remote.inbox.description")),
            ))
            .child(inbox)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inbox_presets_keep_custom_disk_guards_without_rounding_or_duplicates() {
        for selected in [0, 123456, 256 * 1024 * 1024, 1 << 30, 1 << 40] {
            let opts = presets(selected);
            assert_eq!(
                opts.iter().filter(|(value, _)| *value == selected).count(),
                1
            );
            assert_eq!(&opts[1], &(512 * 1024 * 1024, "512 MB".to_owned()));
        }
    }
}
