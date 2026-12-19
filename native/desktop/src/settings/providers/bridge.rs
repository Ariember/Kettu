//! Compact local official protocol-bridge status, explicit install confirmation,
//! and cancel/retry card placed next to agent protocol-conversion toggles.
use gpui::{Context, Div, FontWeight, SharedString, div, prelude::*, px, relative};

use super::super::controls::{
    PillTone, card, danger_btn, ghost_btn, primary_btn, secondary_btn, status_pill,
};
use crate::{
    Workbench,
    providers_live::{
        BridgeInstallConfirm, BridgePhase, BridgeSnapshot, progress_percent, safe_bridge_reason,
    },
    ui::{Theme, col, icon, row},
};

pub(super) struct BridgeCardState {
    pub(super) snapshot: Option<BridgeSnapshot>,
    pub(super) busy: bool,
    pub(super) installing: bool,
    pub(super) cancelling: bool,
    pub(super) failed: bool,
    pub(super) last_error: Option<String>,
    pub(super) confirm: Option<BridgeInstallConfirm>,
}

impl BridgeCardState {
    pub(super) fn from_workbench(wb: &Workbench) -> Self {
        let b = &wb.live_providers.bridge;
        Self {
            snapshot: b.snapshot.clone(),
            busy: b.is_busy(),
            installing: b.is_installing(),
            cancelling: b.is_cancelling(),
            failed: b.failed,
            last_error: b.last_error.clone(),
            confirm: b.confirm,
        }
    }
}

fn phase_badge(t: Theme, state: &BridgeCardState) -> (PillTone, String) {
    let Some(snap) = state.snapshot.as_ref() else {
        return if state.failed {
            (
                PillTone::Warning,
                t.tr("Unavailable", "暂不可用").to_owned(),
            )
        } else {
            (PillTone::Neutral, t.tr("Checking…", "检查中…").to_owned())
        };
    };
    if !snap.supported {
        return (PillTone::Neutral, t.tr("Unsupported", "不支持").to_owned());
    }
    match snap.state {
        BridgePhase::Installing => {
            let label = match progress_percent(snap.progress) {
                Some(pct) if t.zh => format!("安装中 {pct}%…"),
                Some(pct) => format!("Installing {pct}%…"),
                None => t.tr("Installing…", "安装中…").to_owned(),
            };
            (PillTone::Accent, label)
        }
        BridgePhase::Ready => (PillTone::Success, t.tr("Ready", "已就绪").to_owned()),
        BridgePhase::Failed => (PillTone::Warning, t.tr("Failed", "异常").to_owned()),
        BridgePhase::Idle => {
            if snap.installed && snap.reason.as_deref() != Some("version_mismatch") {
                (PillTone::Success, t.tr("Ready", "已就绪").to_owned())
            } else {
                (
                    PillTone::Warning,
                    t.tr("Not installed", "未安装").to_owned(),
                )
            }
        }
    }
}

fn status_summary(t: Theme, state: &BridgeCardState) -> String {
    let Some(snap) = state.snapshot.as_ref() else {
        return if state.failed {
            state
                .last_error
                .as_deref()
                .map_or_else(
                    || {
                        t.tr(
                            "Could not check the local protocol bridge component. Normal provider management stays available.",
                            "无法检查本机官方协议转换组件状态，普通模型 API 管理不受影响。",
                        )
                    },
                    |code| safe_bridge_reason(t, code),
                )
                .to_owned()
        } else {
            t.tr(
                "Checking whether the official signed local protocol bridge component is installed…",
                "正在检查本机官方签名的协议转换组件安装状态…",
            )
            .to_owned()
        };
    };

    if !snap.supported {
        return safe_bridge_reason(t, "unsupported").to_owned();
    }

    match snap.state {
        BridgePhase::Installing => t
            .tr(
                "Downloading and verifying the pinned official signed protocol bridge component. You can cancel at any time.",
                "正在下载并校验官方签名的固定版本协议转换组件，可随时取消。",
            )
            .to_owned(),
        BridgePhase::Ready => t
            .tr(
                "Official signed local protocol bridge is verified and ready for cross-protocol agent routes.",
                "本机官方签名协议转换组件已校验就绪，可用于跨协议智能体路由。",
            )
            .to_owned(),
        BridgePhase::Failed => snap
            .reason
            .as_deref()
            .map_or_else(
                || safe_bridge_reason(t, "install_failed"),
                |code| safe_bridge_reason(t, code),
            )
            .to_owned(),
        BridgePhase::Idle => {
            if let Some(code) = snap.reason.as_deref().filter(|s| !s.is_empty()) {
                safe_bridge_reason(t, code).to_owned()
            } else if snap.installed {
                t.tr(
                    "Official signed local protocol bridge is installed and ready for cross-protocol routes.",
                    "本机官方签名协议转换组件已安装，可用于跨协议路由。",
                )
                .to_owned()
            } else {
                t.tr(
                    "Required for cross-protocol routes (e.g. Anthropic ↔ OpenAI). Installing verifies the official signature and never auto-enables conversion.",
                    "跨协议转换（如 Anthropic ↔ OpenAI）需先安装官方签名组件。安装仅验证并落盘，不会自动开启任何转换开关。",
                )
                .to_owned()
            }
        }
    }
}

fn render_install_confirm(
    t: Theme,
    narrow: bool,
    snap: &BridgeSnapshot,
    confirm: BridgeInstallConfirm,
    cx: &mut Context<Workbench>,
) -> Div {
    let version_part = if snap.version.is_empty() {
        t.tr("pinned official release", "仓库固定官方版本")
            .to_owned()
    } else {
        format!("v{}", snap.version)
    };
    let summary = if t.zh {
        format!(
            "官方协议转换组件 · {version_part} · 官方签名清单与 SHA-256 摘要校验 · rev {}",
            confirm.revision
        )
    } else {
        format!(
            "Official protocol bridge · {version_part} · Signed manifest & SHA-256 verification · rev {}",
            confirm.revision
        )
    };
    let warning = t.tr(
        "Downloads the pinned official release into this profile only after your confirmation. Does not auto-enable protocol conversion on any agent or alter desktop sharing state.",
        "仅在你确认后下载仓库固定版本并校验官方签名与摘要；不会自动开启任何智能体的协议转换，也不影响本机桌面共享状态。",
    );

    let body = col()
        .flex_1()
        .min_w_0()
        .gap(px(4.))
        .child(
            row()
                .gap(px(6.))
                .child(icon("Shield01Icon", 14., t.c("settings-warn-ink")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(t.ui - 0.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-strong"))
                        .child(t.tr(
                            "Confirm downloading official protocol bridge",
                            "确认下载并安装官方协议转换组件",
                        )),
                ),
        )
        .child(
            div()
                .font_family("JetBrains Mono")
                .text_size(px(t.ui - 2.))
                .text_color(t.c("shell-ink"))
                .child(SharedString::from(summary)),
        )
        .child(
            div()
                .text_size(px(t.ui - 1.5))
                .line_height(px(16.))
                .text_color(t.c("settings-warn-ink"))
                .child(SharedString::from(warning.to_owned())),
        );

    let actions = row()
        .gap(px(6.))
        .flex_wrap()
        .child(ghost_btn(
            t,
            "live-bridge-cancel-confirm",
            t.tr("Cancel", "取消"),
            cx,
            |this, _, cx| this.cancel_provider_bridge_confirm(cx),
        ))
        .child(primary_btn(
            t,
            "live-bridge-confirm-install",
            t.tr("Confirm install", "确认安装"),
            Some("CheckmarkCircle02Icon"),
            cx,
            |this, _, cx| this.confirm_provider_bridge_install(cx),
        ));

    let inner = if narrow {
        col().gap(px(8.)).child(body).child(actions)
    } else {
        row()
            .gap(px(12.))
            .justify_between()
            .items_start()
            .child(body)
            .child(div().flex_shrink_0().child(actions))
    };

    div()
        .px(px(14.))
        .py(px(10.))
        .bg(t.c("settings-warn-bg"))
        .border_t_1()
        .border_color(t.c("border-subtle"))
        .child(inner)
}

fn render_bridge_error(
    t: Theme,
    narrow: bool,
    code: &str,
    busy: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let mut actions = row().gap(px(6.)).flex_wrap();
    if !busy {
        actions = actions
            .child(ghost_btn(
                t,
                "live-bridge-dismiss-err",
                t.tr("Dismiss", "关闭"),
                cx,
                |this, _, cx| this.dismiss_provider_bridge_error(cx),
            ))
            .child(secondary_btn(
                t,
                "live-bridge-retry-err",
                t.tr("Retry", "重试"),
                Some("RefreshIcon"),
                cx,
                |this, _, cx| this.refresh_provider_bridge(cx),
            ));
    }
    let msg = row()
        .flex_1()
        .min_w_0()
        .gap(px(6.))
        .child(icon("AlertCircleIcon", 14., t.c("settings-warn-ink")))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(t.ui - 1.))
                .line_height(px(17.))
                .text_color(t.c("settings-warn-ink"))
                .child(safe_bridge_reason(t, code)),
        );
    let inner = if narrow {
        col().gap(px(8.)).child(msg).child(actions)
    } else {
        row()
            .gap(px(10.))
            .justify_between()
            .child(msg)
            .child(div().flex_shrink_0().child(actions))
    };
    div()
        .px(px(14.))
        .py(px(8.))
        .bg(t.c("settings-warn-bg"))
        .border_t_1()
        .border_color(t.c("border-subtle"))
        .child(inner)
}

pub(super) fn render_bridge_card(
    t: Theme,
    narrow: bool,
    state: &BridgeCardState,
    cx: &mut Context<Workbench>,
) -> Div {
    let (badge_tone, badge_label) = phase_badge(t, state);
    let summary = status_summary(t, state);

    let mut title_row = row()
        .gap(px(6.))
        .flex_wrap()
        .child(
            div()
                .text_size(px(t.ui - 0.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-strong"))
                .child(t.tr("Local protocol bridge", "本机官方协议转换组件")),
        )
        .child(status_pill(t, badge_tone, &badge_label));

    if let Some(ver) = state
        .snapshot
        .as_ref()
        .map(|s| s.version.trim())
        .filter(|v| !v.is_empty())
    {
        title_row = title_row.child(status_pill(t, PillTone::Neutral, &format!("v{ver}")));
    }

    let mut left_body = col().flex_1().min_w_0().gap(px(4.)).child(title_row).child(
        div()
            .text_size(px(t.ui - 1.5))
            .line_height(px(16.))
            .text_color(t.c("shell-muted"))
            .child(SharedString::from(summary)),
    );

    if state.installing
        && let Some(pct) = state
            .snapshot
            .as_ref()
            .and_then(|s| progress_percent(s.progress))
    {
        left_body = left_body.child(
            div()
                .mt(px(4.))
                .w_full()
                .h(px(4.))
                .rounded(px(2.))
                .bg(t.c("bg-subtle"))
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(relative(f32::from(pct) / 100.))
                        .bg(t.c("control-on")),
                ),
        );
    }

    let lead = row()
        .flex_1()
        .min_w_0()
        .items_start()
        .gap(px(10.))
        .child(
            row()
                .size(px(28.))
                .flex_shrink_0()
                .justify_center()
                .rounded(px(7.))
                .bg(t.c("bg-subtle"))
                .child(icon("PlugSocketIcon", 14., t.c("shell-ink"))),
        )
        .child(left_body);

    let mut actions = row().gap(px(6.)).flex_wrap();
    if state.installing {
        if state.cancelling {
            actions = actions.child(status_pill(
                t,
                PillTone::Neutral,
                t.tr("Cancelling…", "正在取消…"),
            ));
        } else {
            actions = actions.child(danger_btn(
                t,
                "live-bridge-cancel-install",
                t.tr("Cancel", "取消安装"),
                false,
                cx,
                |this, _, cx| this.cancel_provider_bridge_install(cx),
            ));
        }
    } else if state.busy {
        actions = actions.child(status_pill(
            t,
            PillTone::Neutral,
            t.tr("Checking…", "检查中…"),
        ));
    } else if let Some(snap) = state.snapshot.as_ref() {
        if snap.can_install() {
            let install_label = if snap.state == BridgePhase::Failed {
                t.tr("Retry install", "重试安装")
            } else if snap.reason.as_deref() == Some("version_mismatch") {
                t.tr("Reinstall", "重新安装")
            } else {
                t.tr("Install", "安装组件")
            };
            actions = actions.child(primary_btn(
                t,
                "live-bridge-stage-install",
                install_label,
                Some("Download01Icon"),
                cx,
                |this, _, cx| this.stage_provider_bridge_install(cx),
            ));
        }
        actions = actions.child(ghost_btn(
            t,
            "live-bridge-refresh",
            t.tr("Refresh", "刷新"),
            cx,
            |this, _, cx| this.refresh_provider_bridge(cx),
        ));
    } else if state.failed {
        actions = actions.child(secondary_btn(
            t,
            "live-bridge-retry-initial",
            t.tr("Retry", "重试"),
            Some("RefreshIcon"),
            cx,
            |this, _, cx| this.refresh_provider_bridge(cx),
        ));
    }

    let top = if narrow {
        col()
            .px(px(16.))
            .py(px(12.))
            .gap(px(10.))
            .child(lead)
            .child(actions)
    } else {
        row()
            .px(px(16.))
            .py(px(12.))
            .gap(px(12.))
            .justify_between()
            .items_start()
            .child(lead)
            .child(div().flex_shrink_0().child(actions))
    };

    let mut box_card = card(t, false).child(top);

    if let Some(code) = state.last_error.as_deref()
        && state.snapshot.is_some()
    {
        box_card = box_card.child(render_bridge_error(t, narrow, code, state.busy, cx));
    }

    if let (Some(snap), Some(confirm)) = (state.snapshot.as_ref(), state.confirm)
        && confirm.still_valid_for(snap)
    {
        box_card = box_card.child(render_install_confirm(t, narrow, snap, confirm, cx));
    }

    box_card
}
