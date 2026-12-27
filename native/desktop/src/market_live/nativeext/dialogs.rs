//! Upstream-aligned confirmation dialogs for Tier 3 native plugins:
//! - `NativeInstallDialog` (`native-install-dialog.tsx`): single consent before downloading & running outside sandbox
//! - `ConfirmUninstallDialog` (`native-plugin-home.tsx`): single confirmation before deleting managed binaries
//! - `NativePluginSessionGuardDialog` (`update-dialogs.tsx`): active-session guard before in-place update

use gpui::prelude::*;
use gpui::{AnyElement, Div, MouseButton, div, px};

use crate::Workbench;
use crate::catalog::widgets::{
    BtnSize, BtnVariant, PillTone, button_base, status_pill, text_medium,
};
use crate::ui::{Theme, col, dialog_shadow, icon, motion, row, sheet, test_target};

use super::WireNativePlugin;
use super::view::permission_label;

fn modal_backdrop(id: &'static str, content: Div, t: Theme) -> AnyElement {
    div()
        .id(id)
        .role(gpui::Role::Dialog)
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .p(px(20.))
        .bg(t.c("scrim"))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(motion::enter(
            content.h_auto().max_h_full(),
            "native-dialog-enter",
            (0., 6.),
            160,
            t,
        ))
        .into_any_element()
}

fn dialog_group_heading(label: &'static str, t: Theme) -> Div {
    div()
        .text_size(px(11.5))
        .font_weight(text_medium(label))
        .text_color(t.c("shell-faint"))
        .child(label)
}

fn dialog_info_line(
    icon_name: &'static str,
    icon_color: gpui::Hsla,
    title: String,
    note: Option<String>,
    badge: Option<(&'static str, PillTone)>,
    t: Theme,
) -> Div {
    row()
        .w_full()
        .items_start()
        .gap(px(10.))
        .py(px(7.))
        .child(icon(icon_name, 15., icon_color))
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(text_medium(&title))
                                .text_color(t.c("shell-ink"))
                                .child(title),
                        )
                        .when_some(badge, |el, (lbl, tone)| el.child(status_pill(t, lbl, tone))),
                )
                .when_some(note, |el, text| {
                    el.child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(17.5))
                            .text_color(t.c("shell-muted"))
                            .child(text),
                    )
                }),
        )
}

impl Workbench {
    pub(super) fn render_nativeext_modal(
        &self,
        cx: &mut gpui::Context<Self>,
    ) -> Option<AnyElement> {
        if let Some(pid) = self
            .live_market
            .nativeext
            .install_dialog_plugin_id
            .as_deref()
            && let Some(plugin) = self.live_market.nativeext.find_plugin(pid)
        {
            return Some(self.render_native_install_dialog(plugin, cx));
        }
        if let Some(pid) = self
            .live_market
            .nativeext
            .uninstall_dialog_plugin_id
            .as_deref()
            && let Some(plugin) = self.live_market.nativeext.find_plugin(pid)
        {
            return Some(self.render_native_uninstall_dialog(plugin, cx));
        }
        if let Some(pid) = self
            .live_market
            .nativeext
            .session_guard_plugin_id
            .as_deref()
            && let Some(plugin) = self.live_market.nativeext.find_plugin(pid)
        {
            return Some(self.render_native_session_guard_dialog(plugin, cx));
        }
        if let Some(pid) = self
            .live_market
            .nativeext
            .turn_on_recalled_plugin_id
            .as_deref()
            && let Some(plugin) = self.live_market.nativeext.find_plugin(pid)
        {
            return Some(self.render_turn_on_recalled_dialog(plugin, cx));
        }
        None
    }

    fn render_native_install_dialog(
        &self,
        plugin: &WireNativePlugin,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let host = self.live_market.nativeext.host_name().to_owned();
        let pid_confirm = plugin.id.clone();
        let busy = self.live_market.nativeext.busy_plugin.is_some();
        let active_recall = plugin.recall.as_ref().filter(|r| r.stopped);
        let recall_id_for_install = active_recall.map(|r| r.id.clone());

        let title = if t.zh {
            format!("安装 {}", plugin.title)
        } else {
            format!("Install {}", plugin.title)
        };
        let byline = if t.zh {
            format!("{} 发布 · v{}", plugin.publisher, plugin.version)
        } else {
            format!("Published by {} · v{}", plugin.publisher, plugin.version)
        };
        let signature_note = match plugin.permissions.signing_identity.as_deref() {
            Some(identity) if plugin.permissions.notarized => {
                if t.zh {
                    format!("已由 {identity} 签名并通过系统公证")
                } else {
                    format!("Signed by {identity} · Notarized")
                }
            }
            Some(identity) => {
                if t.zh {
                    format!("已由 {identity} 签名")
                } else {
                    format!("Signed by {identity}")
                }
            }
            None => t
                .tr(
                    "Verified with Ed25519 manifest & SHA-256",
                    "通过 Ed25519 清单与 SHA-256 校验",
                )
                .to_owned(),
        };

        let installs_on_title = if t.zh {
            format!("仅安装到本机（{host}）")
        } else {
            format!("Only this computer ({host})")
        };
        let size_note = if t.zh {
            format!("下载大小：{}", plugin.size_label)
        } else {
            format!("Size: {}", plugin.size_label)
        };
        let perm_title = if plugin.permissions.title.is_empty() {
            t.tr(
                "Runs outside the sandbox with restricted access",
                "以受限原生权限在沙盒外运行",
            )
            .to_owned()
        } else {
            plugin.permissions.title.clone()
        };

        let mut body = col()
            .w_full()
            .gap(px(12.))
            .when_some(active_recall, |el, recall| {
                el.child(
                    row()
                        .w_full()
                        .p(px(11.))
                        .gap(px(8.))
                        .items_start()
                        .rounded(px(9.))
                        .bg(t.c("tone-red-fill"))
                        .border_1()
                        .border_color(t.c("tone-red-edge"))
                        .child(icon("Alert02Icon", 15., t.c("tone-red")))
                        .child(
                            col()
                                .flex_1()
                                .gap(px(3.))
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(text_medium(
                                            t.tr("Recalled plugin warning", "已召回插件警告"),
                                        ))
                                        .text_color(t.c("tone-red"))
                                        .child(t.tr("Recalled plugin warning", "已召回插件警告")),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .line_height(px(17.5))
                                        .text_color(t.c("shell-ink"))
                                        .child(recall.reason.clone()),
                                ),
                        ),
                )
            })
            .child(
                col()
                    .gap(px(2.))
                    .child(dialog_group_heading(t.tr("Installs on", "安装位置"), t))
                    .child(dialog_info_line(
                        "Store01Icon",
                        t.c("shell-muted"),
                        installs_on_title,
                        Some(size_note),
                        None,
                        t,
                    ))
                    .child(dialog_info_line(
                        "Shield01Icon",
                        t.c("shell-muted"),
                        t.tr("Signature & integrity", "签名与完整性").to_owned(),
                        Some(signature_note),
                        None,
                        t,
                    )),
            )
            .child(
                col()
                    .gap(px(2.))
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(dialog_group_heading(t.tr("What it can do", "权限范围"), t))
                    .child(dialog_info_line(
                        "Alert02Icon",
                        t.c("tone-red"),
                        perm_title,
                        Some(plugin.permissions.description.clone()),
                        Some((t.tr("High risk", "高风险"), PillTone::Bad)),
                        t,
                    ))
                    .children(plugin.permissions.declared.iter().map(|perm| {
                        let (name, desc) = permission_label(&perm.permission, t);
                        dialog_info_line(
                            "Shield01Icon",
                            t.c("shell-muted"),
                            name.to_owned(),
                            Some(desc.to_owned()),
                            None,
                            t,
                        )
                    })),
            );

        if !plugin.permissions.tcc_permissions.is_empty() {
            body = body.child(
                col()
                    .gap(px(2.))
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(dialog_group_heading(
                        t.tr("System permissions requested", "系统将请求的权限"),
                        t,
                    ))
                    .children(plugin.permissions.tcc_permissions.iter().map(|perm| {
                        let (p_title, p_note) = match perm.as_str() {
                            "Screen Recording" => (
                                t.tr("Screen Recording", "屏幕录制").to_owned(),
                                Some(
                                    t.tr(
                                        "Allows capturing your display when you turn on sharing.",
                                        "在你开启共享时允许采集屏幕画面。",
                                    )
                                    .to_owned(),
                                ),
                            ),
                            "Accessibility" => (
                                t.tr("Accessibility", "辅助功能").to_owned(),
                                Some(
                                    t.tr(
                                        "Allows forwarding remote mouse and keyboard control.",
                                        "允许转发远程鼠标与键盘控制。",
                                    )
                                    .to_owned(),
                                ),
                            ),
                            other => (other.to_owned(), None),
                        };
                        dialog_info_line(
                            "Shield01Icon",
                            t.c("shell-muted"),
                            p_title,
                            p_note,
                            None,
                            t,
                        )
                    })),
            );
        }

        let card = sheet(t)
            .w(px(480.))
            .max_w_full()
            .p(px(20.))
            .gap(px(14.))
            .rounded(px(14.))
            .shadow(dialog_shadow(t))
            .child(
                col()
                    .flex_none()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(text_medium(&title))
                            .text_color(t.c("shell-ink"))
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-muted"))
                            .child(byline),
                    ),
            )
            .child(
                div()
                    .id("nativeext-install-permissions")
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
            .child(
                row()
                    .w_full()
                    .flex_none()
                    .flex_wrap()
                    .justify_between()
                    .items_center()
                    .gap(px(10.))
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .flex_1()
                            .min_w(px(160.))
                            .gap(px(6.))
                            .items_center()
                            .child(icon("Alert02Icon", 13., t.c("shell-muted")))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(t.tr(
                                        "Runs outside the sandbox after signature check.",
                                        "通过签名校验后在沙盒外运行。",
                                    )),
                            ),
                    )
                    .child(
                        test_target(row(), "market-native-cancel")
                            .gap(px(8.))
                            .child(
                                button_base(
                                    "nativeext-install-cancel",
                                    t.tr("Cancel", "取消"),
                                    None,
                                    BtnVariant::Ghost,
                                    BtnSize::Md,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.live_market.nativeext.install_dialog_plugin_id = None;
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                test_target(row(), "market-native-confirm").child(
                                    button_base(
                                        "nativeext-install-confirm",
                                        if active_recall.is_some() {
                                            t.tr("Install anyway", "仍然安装")
                                        } else {
                                            t.tr("Install", "安装")
                                        },
                                        None,
                                        if active_recall.is_some() {
                                            BtnVariant::Danger
                                        } else {
                                            BtnVariant::Primary
                                        },
                                        BtnSize::Md,
                                        t,
                                    )
                                    .when(busy, |btn| {
                                        btn.opacity(0.55).cursor_default().tab_stop(false)
                                    })
                                    .when(!busy, |btn| {
                                        btn.on_click(cx.listener(move |this, _, _, cx| {
                                            this.request_nativeext_install(
                                                pid_confirm.clone(),
                                                recall_id_for_install.clone(),
                                                cx,
                                            );
                                            cx.notify();
                                        }))
                                    }),
                                ),
                            ),
                    ),
            );

        modal_backdrop("nativeext-install-backdrop", card, t)
    }

    fn render_native_uninstall_dialog(
        &self,
        plugin: &WireNativePlugin,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let pid_confirm = plugin.id.clone();
        let busy = self.live_market.nativeext.is_plugin_busy(&plugin.id);

        let title = if t.zh {
            format!("卸载 {}？", plugin.title)
        } else {
            format!("Uninstall {}?", plugin.title)
        };
        let body = if plugin.is_dynamic_island {
            if t.zh {
                format!(
                    "这会停止灵动岛、删除 {} 的本地文件，并自动恢复系统通知。",
                    plugin.size_label
                )
            } else {
                format!(
                    "This stops Dynamic Island, removes {} of local files, and restores system notifications.",
                    plugin.size_label
                )
            }
        } else if plugin.shares_screen {
            if t.zh {
                format!(
                    "这会立即断开当前远程桌面会话、删除 {} 的本地文件并关闭远程桌面访问。",
                    plugin.size_label
                )
            } else {
                format!(
                    "This disconnects any active Remote Desktop session, removes {} of local files, and turns off remote desktop access.",
                    plugin.size_label
                )
            }
        } else if t.zh {
            format!(
                "这会停止 {} 并删除 {} 的受管文件。",
                plugin.title, plugin.size_label
            )
        } else {
            format!(
                "This stops {} and removes {} of managed files.",
                plugin.title, plugin.size_label
            )
        };

        let card = sheet(t)
            .w(px(420.))
            .max_w_full()
            .p(px(20.))
            .gap(px(14.))
            .rounded(px(14.))
            .shadow(dialog_shadow(t))
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(text_medium(&title))
                    .text_color(t.c("shell-ink"))
                    .child(title),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .line_height(px(19.5))
                    .text_color(t.c("shell-muted"))
                    .child(body),
            )
            .child(
                row()
                    .w_full()
                    .justify_end()
                    .gap(px(8.))
                    .pt(px(8.))
                    .child(
                        button_base(
                            "nativeext-uninstall-cancel",
                            t.tr("Cancel", "取消"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Md,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.nativeext.uninstall_dialog_plugin_id = None;
                            cx.notify();
                        })),
                    )
                    .child(
                        button_base(
                            "nativeext-uninstall-confirm",
                            t.tr("Uninstall", "卸载"),
                            Some("Delete02Icon"),
                            BtnVariant::Danger,
                            BtnSize::Md,
                            t,
                        )
                        .when(!busy, |btn| {
                            btn.on_click(cx.listener(move |this, _, _, cx| {
                                this.request_nativeext_uninstall(pid_confirm.clone(), cx);
                                cx.notify();
                            }))
                        }),
                    ),
            );

        modal_backdrop("nativeext-uninstall-backdrop", card, t)
    }

    fn render_native_session_guard_dialog(
        &self,
        plugin: &WireNativePlugin,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let pid_now = plugin.id.clone();
        let pid_defer = plugin.id.clone();
        let busy = self.live_market.nativeext.is_plugin_busy(&plugin.id);
        let from_ver = plugin
            .installed_version
            .as_deref()
            .unwrap_or(plugin.version.as_str());
        let to_ver = plugin.latest_version.as_deref().unwrap_or("");

        let title = if t.zh {
            format!("正在使用 {}，选择更新时机", plugin.title)
        } else {
            format!("{} is currently in use", plugin.title)
        };
        let body = if let Some(device) = plugin.active_session_label.as_deref() {
            if t.zh {
                format!(
                    "设备“{device}”正在使用 {}。建议在断开连接后自动更新，以免中断当前控制。",
                    plugin.title
                )
            } else {
                format!(
                    "{device} is currently connected to {}. Updating after disconnect avoids interrupting the active session.",
                    plugin.title
                )
            }
        } else if t.zh {
            format!(
                "当前有 {} 个活跃会话正在使用 {}。建议在断开连接后自动更新。",
                plugin.active_session_count.max(1),
                plugin.title
            )
        } else {
            format!(
                "{} active session(s) are currently using {}. Updating after disconnect avoids interrupting them.",
                plugin.active_session_count.max(1),
                plugin.title
            )
        };

        let card = sheet(t)
            .w(px(460.))
            .max_w_full()
            .p(px(20.))
            .gap(px(14.))
            .rounded(px(14.))
            .shadow(dialog_shadow(t))
            .child(
                col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(text_medium(&title))
                            .text_color(t.c("shell-ink"))
                            .child(title),
                    )
                    .when(!to_ver.is_empty(), |el| {
                        el.child(status_pill(
                            t,
                            format!("v{from_ver} -> v{to_ver}"),
                            PillTone::Accent,
                        ))
                    }),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .line_height(px(19.5))
                    .text_color(t.c("shell-muted"))
                    .child(body),
            )
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_end()
                    .gap(px(8.))
                    .pt(px(8.))
                    .child(
                        button_base(
                            "nativeext-guard-cancel",
                            t.tr("Cancel", "取消"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Md,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.nativeext.session_guard_plugin_id = None;
                            cx.notify();
                        })),
                    )
                    .child(
                        button_base(
                            "nativeext-guard-now",
                            t.tr("Disconnect & update", "断开并立即更新"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Md,
                            t,
                        )
                        .when(!busy, |btn| {
                            btn.on_click(cx.listener(move |this, _, _, cx| {
                                this.request_nativeext_update(pid_now.clone(), true, cx);
                                cx.notify();
                            }))
                        }),
                    )
                    .child(
                        button_base(
                            "nativeext-guard-defer",
                            t.tr("Update after disconnect", "断开后自动更新"),
                            None,
                            BtnVariant::Primary,
                            BtnSize::Md,
                            t,
                        )
                        .when(!busy, |btn| {
                            btn.on_click(cx.listener(move |this, _, _, cx| {
                                this.request_nativeext_defer_update(pid_defer.clone(), true, cx);
                                cx.notify();
                            }))
                        }),
                    ),
            );

        modal_backdrop("nativeext-guard-backdrop", card, t)
    }

    fn render_turn_on_recalled_dialog(
        &self,
        plugin: &WireNativePlugin,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let pid_confirm = plugin.id.clone();
        let recall_id = plugin.recall.as_ref().map(|r| r.id.clone());
        let reason = plugin
            .recall
            .as_ref()
            .map(|r| r.reason.clone())
            .unwrap_or_default();
        let busy = self.live_market.nativeext.is_plugin_busy(&plugin.id);

        let title = if t.zh {
            format!("仍然开启 {}？", plugin.title)
        } else {
            format!("Turn on {} anyway?", plugin.title)
        };

        let card = sheet(t)
            .w(px(430.))
            .max_w_full()
            .p(px(20.))
            .gap(px(14.))
            .rounded(px(14.))
            .shadow(dialog_shadow(t))
            .child(
                row()
                    .gap(px(8.))
                    .items_center()
                    .child(icon("Alert02Icon", 16., t.c("tone-red")))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(text_medium(&title))
                            .text_color(t.c("shell-ink"))
                            .child(title),
                    ),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .line_height(px(19.5))
                    .text_color(t.c("shell-ink"))
                    .child(reason),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "This plugin was stopped by a security recall. Only turn it back on if you accept the risk.",
                        "该插件因安全召回而被自动停用。仅在你明确了解并接受风险时继续开启。",
                    )),
            )
            .child(
                row()
                    .w_full()
                    .justify_end()
                    .gap(px(8.))
                    .pt(px(8.))
                    .child(
                        button_base(
                            "nativeext-recalled-cancel",
                            t.tr("Cancel", "取消"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Md,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.nativeext.turn_on_recalled_plugin_id = None;
                            cx.notify();
                        })),
                    )
                    .child(
                        button_base(
                            "nativeext-recalled-confirm",
                            t.tr("Turn on anyway", "仍然开启"),
                            None,
                            BtnVariant::Danger,
                            BtnSize::Md,
                            t,
                        )
                        .when(!busy, |btn| {
                            btn.on_click(cx.listener(move |this, _, _, cx| {
                                this.request_nativeext_set_enabled(
                                    pid_confirm.clone(),
                                    true,
                                    recall_id.clone(),
                                    cx,
                                );
                                cx.notify();
                            }))
                        }),
                    ),
            );

        modal_backdrop("nativeext-recalled-backdrop", card, t)
    }
}
