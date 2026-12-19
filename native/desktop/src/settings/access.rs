//! Live Settings > Remote control page combining remote computer management
//! (`hosts_live::State`) with local device & SSH access management (`access_live::State`).
//! Remote computers load and operate independently of the local device/SSH access snapshot.
use gpui::{AnyElement, Context, Div, FontWeight, Hsla, SharedString, Window, div, prelude::*, px};

use super::controls::{
    PillTone, card, danger_btn, empty_state_card, ghost_btn, group_head, page_header,
    secondary_btn, status_pill,
};
use crate::{
    Workbench,
    access_live::{
        ActionNotice, AllowedDevice, Mutation, Section, Snapshot, SshForward, SshLease, SshLevel,
        SshTier, format_expiry, format_lease_targets, now_unix_ms, safe_error_message,
    },
    ui::{Theme, col, icon, row},
};

struct BannerTone {
    bg: Hsla,
    border: Hsla,
    fg: Hsla,
    glyph: &'static str,
}

#[derive(Clone, Copy)]
struct RowCtx {
    t: Theme,
    narrow: bool,
    busy: bool,
    revision: u64,
}

fn render_banner(
    t: Theme,
    narrow: bool,
    tone: BannerTone,
    title: &str,
    detail: Option<&str>,
    actions: Div,
) -> Div {
    let body = row()
        .flex_1()
        .min_w_0()
        .items_start()
        .gap(px(8.))
        .child(div().pt(px(2.)).child(icon(tone.glyph, 16., tone.fg)))
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(t.ui - 0.5))
                        .line_height(px(18.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(tone.fg)
                        .child(SharedString::from(title.to_owned())),
                )
                .when_some(detail, |el, text| {
                    el.child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .line_height(px(17.))
                            .text_color(t.c("shell-ink"))
                            .child(SharedString::from(text.to_owned())),
                    )
                }),
        );
    let container = if narrow {
        col().gap(px(10.)).child(body).child(actions)
    } else {
        row()
            .gap(px(12.))
            .justify_between()
            .child(body)
            .child(actions.flex_shrink_0())
    };
    container
        .mt(px(12.))
        .px(px(14.))
        .py(px(10.))
        .rounded(px(10.))
        .bg(tone.bg)
        .border_1()
        .border_color(tone.border)
}

fn render_error_banner(
    t: Theme,
    narrow: bool,
    code: &str,
    busy: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let mut actions = row().gap(px(6.));
    if !busy {
        actions = actions
            .child(ghost_btn(
                t,
                "live-access-dismiss-err",
                t.tr("Dismiss", "关闭"),
                cx,
                |this, _, cx| this.dismiss_access_error(cx),
            ))
            .child(secondary_btn(
                t,
                "live-access-retry-err",
                t.tr("Refresh", "刷新"),
                Some("RefreshIcon"),
                cx,
                |this, _, cx| this.refresh_live_access(cx),
            ));
    }
    render_banner(
        t,
        narrow,
        BannerTone {
            bg: t.c("settings-warn-bg"),
            border: t.c("border-subtle"),
            fg: t.c("settings-warn-ink"),
            glyph: "AlertCircleIcon",
        },
        safe_error_message(t, code),
        None,
        actions,
    )
}

fn render_notice_banner(
    t: Theme,
    narrow: bool,
    notice: &ActionNotice,
    cx: &mut Context<Workbench>,
) -> Div {
    let (title, detail) = match notice {
        ActionNotice::DeviceForgotten(label) => (
            if t.zh {
                format!("已从长期允许列表中移除设备：{label}")
            } else {
                format!("Removed always-allowed access for {label}")
            },
            Some(t.tr(
                "Removed from this computer’s always-allowed list. Agents will ask again next time; any active session grant can be revoked separately.",
                "该设备已从这台电脑的长期允许列表中移除，智能体下次使用时会重新询问；当前会话若已单独授权可另行撤回。",
            )),
        ),
        ActionNotice::DeviceRevoked(label) => (
            if t.zh {
                format!("已撤回当前会话对设备 {label} 的访问权限")
            } else {
                format!("Revoked current session access for {label}")
            },
            Some(t.tr(
                "The agent in this session will ask again before using this device. Always-allowed devices on this computer are kept separately.",
                "当前会话中的智能体下次使用该设备时会重新询问；此电脑的长期允许列表不受影响。",
            )),
        ),
        ActionNotice::LeaseRevoked(label) => (
            if t.zh {
                format!("已撤销 SSH 租约：{label}")
            } else {
                format!("Revoked SSH lease: {label}")
            },
            None,
        ),
        ActionNotice::ForwardStopped(label) => (
            if t.zh {
                format!("已停止端口转发：{label}")
            } else {
                format!("Stopped port forward: {label}")
            },
            None,
        ),
    };
    let actions = row().child(ghost_btn(
        t,
        "live-access-dismiss-notice",
        t.tr("Dismiss", "关闭"),
        cx,
        |this, _, cx| this.dismiss_access_notice(cx),
    ));
    render_banner(
        t,
        narrow,
        BannerTone {
            bg: t.c("success-tint"),
            border: t.c("border-subtle"),
            fg: t.c("success"),
            glyph: "CheckmarkCircle02Icon",
        },
        &title,
        detail,
        actions,
    )
}

fn render_confirmation_card(
    t: Theme,
    narrow: bool,
    snapshot: &Snapshot,
    mutation: &Mutation,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    let (title, detail, confirm_label) = match mutation {
        Mutation::ForgetDevice { device_id, .. } => {
            let device = snapshot
                .devices
                .ok_items()?
                .iter()
                .find(|d| d.id == *device_id)?;
            let title = if t.zh {
                format!("确认移除长期允许：{}", device.label)
            } else {
                format!("Confirm removing always-allowed device: {}", device.label)
            };
            let detail = if t.zh {
                format!(
                    "将从这台电脑的长期允许列表中移除 {}（{} · {}）。下次智能体使用该设备时会重新请求你的确认；不会影响其他已允许设备，也不会主动撤销当前已授权会话。",
                    device.label,
                    device.platform.label(t),
                    device.id,
                )
            } else {
                format!(
                    "Removes {} ({} · {}) from this computer’s always-allowed list. Agents will ask for your approval next time they use it. Other allowed devices and active session grants stay unchanged.",
                    device.label,
                    device.platform.label(t),
                    device.id,
                )
            };
            (title, detail, t.tr("Confirm remove", "确认移除"))
        }
        Mutation::RevokeDevice { device_id, .. } => {
            let device = snapshot
                .devices
                .ok_items()?
                .iter()
                .find(|d| d.id == *device_id)?;
            let session_name = snapshot
                .active_session_title
                .as_deref()
                .unwrap_or_else(|| t.tr("current session", "当前会话"));
            let title = if t.zh {
                format!("确认撤回设备授权：{}", device.label)
            } else {
                format!("Confirm revoking device access: {}", device.label)
            };
            let detail = if t.zh {
                format!(
                    "仅撤回“{session_name}”对 {}（{}）的会话级设备访问权限，不影响其他会话或配对设置。",
                    device.label,
                    device.platform.label(t),
                )
            } else {
                format!(
                    "Revokes session-level access to {} ({}) for “{session_name}” only. Other sessions are unchanged.",
                    device.label,
                    device.platform.label(t),
                )
            };
            (title, detail, t.tr("Confirm revoke", "确认撤回"))
        }
        Mutation::RevokeLease { lease_id, .. } => {
            let lease = snapshot
                .leases
                .ok_items()?
                .iter()
                .find(|l| l.id == *lease_id)?;
            let targets = format_lease_targets(lease);
            let title = if t.zh {
                format!("确认撤销单条 SSH 租约：{targets}")
            } else {
                format!("Confirm revoking SSH lease: {targets}")
            };
            let level = match lease.level {
                SshLevel::Read => t.tr("read-only", "只读"),
                SshLevel::Exec => t.tr("exec", "命令执行"),
            };
            let detail = if t.zh {
                format!(
                    "将立即撤销 {} 对 {targets} 的单条 SSH {} 租约，不会影响其他租约。",
                    lease.agent_name, level
                )
            } else {
                format!(
                    "Immediately revokes this single SSH {level} lease for {} on {targets}. Other leases stay active.",
                    lease.agent_name
                )
            };
            (title, detail, t.tr("Confirm revoke", "确认撤销"))
        }
        Mutation::StopForward { forward_id, .. } => {
            let forward = snapshot
                .forwards
                .ok_items()?
                .iter()
                .find(|f| f.id == *forward_id)?;
            let mapping = format!(
                "{}:{} → {}:{}",
                forward.remote_host, forward.remote_port, forward.local_host, forward.local_port
            );
            let title = if t.zh {
                format!("确认停止单条端口转发：{}", forward.server_alias)
            } else {
                format!("Confirm stopping port forward: {}", forward.server_alias)
            };
            let detail = if t.zh {
                format!("仅关闭 {mapping} 这条本地回环转发隧道，不会停止其他转发隧道。")
            } else {
                format!(
                    "Stops only the loopback tunnel {mapping}. Other port forwards stay running."
                )
            };
            (title, detail, t.tr("Confirm stop", "确认停止"))
        }
    };

    let actions = row()
        .gap(px(6.))
        .child(ghost_btn(
            t,
            "live-access-cancel-confirm",
            t.tr("Cancel", "取消"),
            cx,
            |this, _, cx| this.cancel_access_mutation(cx),
        ))
        .child(danger_btn(
            t,
            "live-access-submit-confirm",
            confirm_label,
            true,
            cx,
            |this, _, cx| this.confirm_access_mutation(cx),
        ));

    Some(render_banner(
        t,
        narrow,
        BannerTone {
            bg: t.c("danger-tint"),
            border: t.c("danger-border"),
            fg: t.c("danger"),
            glyph: "Alert02Icon",
        },
        &title,
        Some(&detail),
        actions,
    ))
}

fn render_item_row(t: Theme, narrow: bool, first: bool, content: Div, action: AnyElement) -> Div {
    let base = if narrow {
        col()
            .px(px(14.))
            .py(px(12.))
            .gap(px(10.))
            .child(content.w_full())
            .child(row().flex_wrap().gap(px(8.)).child(action))
    } else {
        row()
            .px(px(16.))
            .py(px(12.))
            .gap(px(16.))
            .justify_between()
            .child(content.flex_1().min_w_0())
            .child(div().flex_shrink_0().child(action))
    };
    base.when(!first, |el| {
        el.border_t_1().border_color(t.c("border-subtle"))
    })
}

fn session_scope_pill(t: Theme, is_current: bool, title: Option<&str>) -> Div {
    if is_current {
        status_pill(t, PillTone::Accent, t.tr("Current session", "当前会话"))
    } else if let Some(name) = title {
        status_pill(t, PillTone::Neutral, name)
    } else {
        status_pill(t, PillTone::Neutral, t.tr("Visible session", "可见会话"))
    }
}

fn render_section_problem(
    t: Theme,
    id: &'static str,
    unavailable: bool,
    code: &str,
    busy: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let title = if unavailable {
        t.tr("Unavailable on this computer", "此电脑暂不可用")
    } else {
        t.tr("Failed to load this section", "读取此项失败")
    };
    let action = (!busy).then(|| {
        secondary_btn(
            t,
            id,
            t.tr("Retry", "重试"),
            Some("RefreshIcon"),
            cx,
            |this, _, cx| this.refresh_live_access(cx),
        )
        .into_any_element()
    });
    empty_state_card(
        t,
        if unavailable {
            "InformationCircleIcon"
        } else {
            "AlertCircleIcon"
        },
        title,
        safe_error_message(t, code),
        action,
    )
}

fn render_devices_section(
    t: Theme,
    narrow: bool,
    busy: bool,
    refresh_control: Option<AnyElement>,
    snapshot: &Snapshot,
    confirm: Option<&Mutation>,
    cx: &mut Context<Workbench>,
) -> Div {
    let mut section = col().child(group_head(
        t,
        t.setting("devices.groups.allowed"),
        snapshot.devices.count(),
        refresh_control,
        None,
    ));

    match &snapshot.devices {
        Section::Unavailable { error } => {
            section = section.child(render_section_problem(
                t,
                "live-access-retry-devices",
                true,
                error,
                busy,
                cx,
            ));
        }
        Section::Error { error } => {
            section = section.child(render_section_problem(
                t,
                "live-access-retry-devices",
                false,
                error,
                busy,
                cx,
            ));
        }
        Section::Ok { items } if items.is_empty() => {
            section = section.child(
                card(t, false).child(
                    div()
                        .px(px(16.))
                        .py(px(12.))
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-muted"))
                        .child(t.setting("devices.allowed.none")),
                ),
            );
        }
        Section::Ok { items } => {
            let row_ctx = RowCtx {
                t,
                narrow,
                busy,
                revision: snapshot.revision,
            };
            let mut list = card(t, false);
            for (idx, device) in items.iter().enumerate() {
                list = list.child(render_device_row(
                    row_ctx,
                    idx,
                    snapshot.active_session_bound,
                    device,
                    confirm,
                    cx,
                ));
            }
            section = section.child(list);
        }
    }

    section
}

fn render_device_row(
    ctx: RowCtx,
    idx: usize,
    active_session_bound: bool,
    device: &AllowedDevice,
    confirm: Option<&Mutation>,
    cx: &mut Context<Workbench>,
) -> Div {
    let RowCtx {
        t,
        narrow,
        busy,
        revision,
    } = ctx;
    let staged = matches!(
        confirm,
        Some(
            Mutation::ForgetDevice { device_id, .. }
                | Mutation::RevokeDevice { device_id, .. }
        ) if device_id == &device.id
    );
    let info = col()
        .gap(px(4.))
        .child(
            row()
                .flex_wrap()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(t.ui))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-strong"))
                        .child(SharedString::from(device.label.clone())),
                )
                .child(status_pill(t, PillTone::Neutral, device.platform.label(t))),
        )
        .child(
            div()
                .text_size(px(t.ui - 1.))
                .text_color(t.c("shell-muted"))
                .child(SharedString::from(device.id.clone())),
        );

    let action = if staged {
        status_pill(t, PillTone::Warning, t.tr("Pending confirm", "待确认")).into_any_element()
    } else if busy {
        status_pill(t, PillTone::Neutral, t.tr("Working…", "处理中…")).into_any_element()
    } else {
        let forget_id = device.id.clone();
        let mut buttons = row().flex_wrap().gap(px(6.));
        if active_session_bound {
            let revoke_id = device.id.clone();
            buttons = buttons.child(secondary_btn(
                t,
                ("live-access-revoke-device", idx),
                t.tr("Revoke in session", "仅撤回当前会话"),
                None,
                cx,
                move |this, _, cx| {
                    this.stage_access_mutation(
                        Mutation::RevokeDevice {
                            device_id: revoke_id.clone(),
                            revision,
                        },
                        cx,
                    );
                },
            ));
        }
        buttons
            .child(danger_btn(
                t,
                ("live-access-forget-device", idx),
                t.tr("Remove always-allowed", "移除长期允许"),
                false,
                cx,
                move |this, _, cx| {
                    this.stage_access_mutation(
                        Mutation::ForgetDevice {
                            device_id: forget_id.clone(),
                            revision,
                        },
                        cx,
                    );
                },
            ))
            .into_any_element()
    };

    render_item_row(t, narrow, idx == 0, info, action)
}

fn render_leases_section(
    t: Theme,
    narrow: bool,
    busy: bool,
    now_ms: i64,
    snapshot: &Snapshot,
    confirm: Option<&Mutation>,
    cx: &mut Context<Workbench>,
) -> Div {
    let mut section = col().child(group_head(
        t,
        t.tr("Active SSH access leases", "活跃 SSH 访问租约"),
        snapshot.leases.count(),
        None,
        Some(t.tr(
            "SSH access granted in your visible sessions. Only summaries are shown; keys and server configs stay on this computer.",
            "当前可见会话中的 SSH 授权。此处仅显示摘要，私钥和服务器配置始终保留在这台电脑上。",
        )),
    ));

    match &snapshot.leases {
        Section::Unavailable { error } => {
            section = section.child(render_section_problem(
                t,
                "live-access-retry-leases",
                true,
                error,
                busy,
                cx,
            ));
        }
        Section::Error { error } => {
            section = section.child(render_section_problem(
                t,
                "live-access-retry-leases",
                false,
                error,
                busy,
                cx,
            ));
        }
        Section::Ok { items } if items.is_empty() => {
            section = section.child(empty_state_card(
                t,
                "ServerStack02Icon",
                t.tr("No active SSH leases", "暂无活跃 SSH 租约"),
                t.tr(
                    "No visible session currently holds an active SSH access lease.",
                    "当前可见会话中均没有正在生效的 SSH 访问租约。",
                ),
                None,
            ));
        }
        Section::Ok { items } => {
            let row_ctx = RowCtx {
                t,
                narrow,
                busy,
                revision: snapshot.revision,
            };
            let mut list = card(t, false);
            for (idx, lease) in items.iter().enumerate() {
                list = list.child(render_lease_row(row_ctx, now_ms, idx, lease, confirm, cx));
            }
            section = section.child(list);
        }
    }

    section
}

fn render_lease_row(
    ctx: RowCtx,
    now_ms: i64,
    idx: usize,
    lease: &SshLease,
    confirm: Option<&Mutation>,
    cx: &mut Context<Workbench>,
) -> Div {
    let RowCtx {
        t,
        narrow,
        busy,
        revision,
    } = ctx;
    let staged = matches!(
        confirm,
        Some(Mutation::RevokeLease { lease_id, .. }) if lease_id == &lease.id
    );
    let level_pill = match lease.level {
        SshLevel::Read => status_pill(t, PillTone::Neutral, t.tr("Read", "只读")),
        SshLevel::Exec => status_pill(t, PillTone::Accent, t.tr("Exec", "执行")),
    };
    let tier_pill = match lease.tier {
        SshTier::Standard => status_pill(t, PillTone::Neutral, t.tr("Standard", "标准")),
        SshTier::Production => status_pill(t, PillTone::Warning, t.tr("Production", "生产")),
    };
    let targets = format_lease_targets(lease);
    let expiry = format_expiry(t, lease.expires_at, now_ms);

    let info = col()
        .gap(px(5.))
        .child(
            row()
                .flex_wrap()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(t.ui))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-strong"))
                        .child(SharedString::from(targets)),
                )
                .child(level_pill)
                .child(tier_pill)
                .child(session_scope_pill(
                    t,
                    lease.is_current_session,
                    lease.session_title.as_deref(),
                )),
        )
        .child(
            row()
                .flex_wrap()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-muted"))
                        .child(SharedString::from(lease.agent_name.clone())),
                )
                .when_some(lease.group_label.as_ref(), |el, group| {
                    el.child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-faint"))
                            .child(SharedString::from(format!("· {group}"))),
                    )
                })
                .child(
                    row()
                        .gap(px(4.))
                        .child(icon("Clock01Icon", 12., t.c("shell-faint")))
                        .child(
                            div()
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("shell-muted"))
                                .child(SharedString::from(expiry)),
                        ),
                ),
        );

    let action = if staged {
        status_pill(t, PillTone::Warning, t.tr("Pending confirm", "待确认")).into_any_element()
    } else if busy {
        status_pill(t, PillTone::Neutral, t.tr("Working…", "处理中…")).into_any_element()
    } else {
        let lease_id = lease.id.clone();
        danger_btn(
            t,
            ("live-access-revoke-lease", idx),
            t.tr("Revoke lease", "撤销租约"),
            false,
            cx,
            move |this, _, cx| {
                this.stage_access_mutation(
                    Mutation::RevokeLease {
                        lease_id: lease_id.clone(),
                        revision,
                    },
                    cx,
                );
            },
        )
        .into_any_element()
    };

    render_item_row(t, narrow, idx == 0, info, action)
}

fn render_forwards_section(
    t: Theme,
    narrow: bool,
    busy: bool,
    snapshot: &Snapshot,
    confirm: Option<&Mutation>,
    cx: &mut Context<Workbench>,
) -> Div {
    let mut section = col().child(group_head(
        t,
        t.tr("Active SSH port forwards", "活跃 SSH 本地端口转发"),
        snapshot.forwards.count(),
        None,
        Some(t.tr(
            "Local loopback tunnels (127.0.0.1) active in your visible sessions. Stop one forward at a time after confirmation.",
            "当前可见会话中运行中的本地回环端口转发隧道（127.0.0.1）。每次确认仅停止单条指定转发。",
        )),
    ));

    match &snapshot.forwards {
        Section::Unavailable { error } => {
            section = section.child(render_section_problem(
                t,
                "live-access-retry-forwards",
                true,
                error,
                busy,
                cx,
            ));
        }
        Section::Error { error } => {
            section = section.child(render_section_problem(
                t,
                "live-access-retry-forwards",
                false,
                error,
                busy,
                cx,
            ));
        }
        Section::Ok { items } if items.is_empty() => {
            section = section.child(empty_state_card(
                t,
                "Link01Icon",
                t.tr("No active SSH port forwards", "暂无活跃 SSH 端口转发"),
                t.tr(
                    "No visible session currently has an active local SSH port forward.",
                    "当前可见会话中没有运行中的 SSH 本地端口转发隧道。",
                ),
                None,
            ));
        }
        Section::Ok { items } => {
            let row_ctx = RowCtx {
                t,
                narrow,
                busy,
                revision: snapshot.revision,
            };
            let mut list = card(t, false);
            for (idx, forward) in items.iter().enumerate() {
                list = list.child(render_forward_row(row_ctx, idx, forward, confirm, cx));
            }
            section = section.child(list);
        }
    }

    section
}

fn render_forward_row(
    ctx: RowCtx,
    idx: usize,
    forward: &SshForward,
    confirm: Option<&Mutation>,
    cx: &mut Context<Workbench>,
) -> Div {
    let RowCtx {
        t,
        narrow,
        busy,
        revision,
    } = ctx;
    let staged = matches!(
        confirm,
        Some(Mutation::StopForward { forward_id, .. }) if forward_id == &forward.id
    );
    let mapping = format!(
        "{}:{} → {}:{}",
        forward.remote_host, forward.remote_port, forward.local_host, forward.local_port
    );

    let info = col()
        .gap(px(4.))
        .child(
            row()
                .flex_wrap()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(t.ui))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-strong"))
                        .child(SharedString::from(forward.server_alias.clone())),
                )
                .child(session_scope_pill(
                    t,
                    forward.is_current_session,
                    forward.session_title.as_deref(),
                )),
        )
        .child(
            div()
                .text_size(px(t.ui - 1.))
                .text_color(t.c("shell-muted"))
                .child(SharedString::from(mapping)),
        );

    let action = if staged {
        status_pill(t, PillTone::Warning, t.tr("Pending confirm", "待确认")).into_any_element()
    } else if busy {
        status_pill(t, PillTone::Neutral, t.tr("Working…", "处理中…")).into_any_element()
    } else {
        let forward_id = forward.id.clone();
        danger_btn(
            t,
            ("live-access-stop-forward", idx),
            t.tr("Stop forward", "停止转发"),
            false,
            cx,
            move |this, _, cx| {
                this.stage_access_mutation(
                    Mutation::StopForward {
                        forward_id: forward_id.clone(),
                        revision,
                    },
                    cx,
                );
            },
        )
        .into_any_element()
    };

    render_item_row(t, narrow, idx == 0, info, action)
}

impl Workbench {
    pub(crate) fn render_allowed_devices(&self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let state = &self.live_access;
        let narrow = self.settings.narrow_page;
        let busy = state.is_busy();
        let mut section = col();
        if let Some(error) = state.last_error.as_deref() {
            section = section.child(render_section_problem(
                t,
                "perm-devices-retry",
                false,
                error,
                busy,
                cx,
            ));
        }
        let Some(snapshot) = state.snapshot.as_ref() else {
            return section
                .child(group_head(
                    t,
                    t.setting("devices.groups.allowed"),
                    None,
                    None,
                    None,
                ))
                .when(state.last_error.is_none(), |el| {
                    el.child(card(t, false).child(
                        div().p(px(16.)).text_color(t.c("shell-muted")).child(
                            if self.live.is_none() {
                                t.setting("devices.allowed.none")
                            } else {
                                t.setting("devices.allowed.loading")
                            },
                        ),
                    ))
                });
        };
        if let Some(mutation @ (Mutation::ForgetDevice { .. } | Mutation::RevokeDevice { .. })) =
            state.confirm.as_ref()
            && let Some(banner) = render_confirmation_card(t, narrow, snapshot, mutation, cx)
        {
            section = section.child(banner);
        }
        section.child(render_devices_section(
            t,
            narrow,
            busy,
            None,
            snapshot,
            state.confirm.as_ref(),
            cx,
        ))
    }

    pub(crate) fn render_live_access_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        if let Some(crate::settings::SubPage::HostDetail(id)) = self.settings.subpage.clone() {
            return self.render_computer_detail(&id, cx);
        }
        if let Some(crate::settings::SubPage::DeviceDetail(id)) = self.settings.subpage.clone() {
            return self.render_device_detail(&id, cx);
        }
        if self.live.is_none() {
            self.prepare_hosting_preview();
            let t = self.theme;
            return col()
                .child(page_header(
                    t,
                    t.setting("sections.remote"),
                    t.setting("pages.remote"),
                ))
                .child(self.render_live_hosting_section(window, cx))
                .children(self.relay_sync_preferences(cx))
                .child(self.render_live_hosts_section(window, cx));
        }
        self.sync_live_access_row();
        let ready = self.services_ready();
        if ready {
            self.load_live_access(cx);
        }

        let t = self.theme;
        let narrow = self.settings.narrow_page;
        let busy = self.live_access.is_busy();
        let mutating = self.live_access.is_mutating();

        let mut page = col().child(page_header(
            t,
            t.tr("Remote control", "远程控制"),
            t.setting("pages.remote"),
        ));

        if !ready {
            return page.child(empty_state_card(
                t,
                "ComputerPhoneSyncIcon",
                t.tr("Local service disconnected", "本机服务未连接"),
                t.tr(
                    "Reconnect to manage remote computers, device access, SSH leases, and active port forwards.",
                    "重新连接后可管理远程电脑、设备授权、SSH 租约与活跃端口转发。",
                ),
                Some(
                    secondary_btn(
                        t,
                        "live-access-reconnect",
                        t.tr("Retry", "重试"),
                        Some("RefreshIcon"),
                        cx,
                        |this, window, cx| this.retry_live(this.active, window, cx),
                    )
                    .into_any_element(),
                ),
            ));
        }

        // Hosting and outbound connections work independently of session permissions.
        page = page
            .child(self.render_live_hosting_section(window, cx))
            .children(self.relay_sync_preferences(cx))
            .child(self.render_live_hosts_section(window, cx));

        let snapshot = self.live_access.snapshot.clone();
        let failed = self.live_access.failed;
        let last_error = self.live_access.last_error.clone();
        let last_notice = self.live_access.last_notice.clone();
        let confirm = self.live_access.confirm.clone();

        let Some(snapshot) = snapshot else {
            if !failed {
                return page;
            }
            page = page.child(group_head(
                t,
                t.tr("Local device & SSH access", "本机设备与 SSH 授权"),
                None,
                None,
                None,
            ));
            let reason = last_error.as_deref().map_or_else(
                || {
                    t.tr(
                        "Could not load access details from this computer.",
                        "无法从这台电脑读取访问权限。",
                    )
                },
                |code| safe_error_message(t, code),
            );
            return page.child(empty_state_card(
                t,
                "AlertCircleIcon",
                t.tr("Failed to load access state", "读取访问权限失败"),
                reason,
                Some(
                    secondary_btn(
                        t,
                        "live-access-retry-initial",
                        t.tr("Retry", "重试"),
                        Some("RefreshIcon"),
                        cx,
                        |this, _, cx| this.refresh_live_access(cx),
                    )
                    .into_any_element(),
                ),
            ));
        };
        let leases = snapshot.leases.count() != Some(0);
        let forwards = snapshot.forwards.count() != Some(0);
        if !leases
            && !forwards
            && last_error.is_none()
            && last_notice.is_none()
            && confirm.is_none()
        {
            return page;
        }
        let refresh_control = if busy {
            status_pill(
                t,
                PillTone::Neutral,
                if mutating {
                    t.tr("Updating…", "更新中…")
                } else {
                    t.tr("Refreshing…", "刷新中…")
                },
            )
            .into_any_element()
        } else {
            secondary_btn(
                t,
                "live-access-refresh",
                t.tr("Refresh", "刷新"),
                Some("RefreshIcon"),
                cx,
                |this, _, cx| this.refresh_live_access(cx),
            )
            .into_any_element()
        };

        if let Some(code) = last_error.as_deref() {
            page = page.child(render_error_banner(t, narrow, code, busy, cx));
        } else if let Some(notice) = last_notice.as_ref() {
            page = page.child(render_notice_banner(t, narrow, notice, cx));
        }

        if let Some(mutation) = confirm.as_ref()
            && let Some(banner) = render_confirmation_card(t, narrow, &snapshot, mutation, cx)
        {
            page = page.child(banner);
        }

        let now_ms = now_unix_ms();
        page = page.child(group_head(
            t,
            t.tr("SSH access", "SSH 授权"),
            None,
            Some(refresh_control),
            None,
        ));
        if leases {
            page = page.child(render_leases_section(
                t,
                narrow,
                busy,
                now_ms,
                &snapshot,
                confirm.as_ref(),
                cx,
            ));
        }
        if forwards {
            page = page.child(render_forwards_section(
                t,
                narrow,
                busy,
                &snapshot,
                confirm.as_ref(),
                cx,
            ));
        }
        page
    }
}
