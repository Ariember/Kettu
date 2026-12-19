//! GPUI view for Settings › Account › Cloud sync.
//! Renders truthful status, explicit confirmations, busy/cancel state, one-time masked
//! recovery code input, recoverable errors, sync counts/timestamps, and honest scope limits.

pub(super) mod backends;
mod dialogs;
mod handoff;
mod intro;
mod preferences;
mod reset;
mod status;
mod workspace;
use super::collections::{Collection, Decision};
use super::sync::{DialogKind, MAX_BACKUPS};
use preferences::Choice;

use gpui::{
    AnyElement, Context, Div, Entity, FontWeight, MouseButton, SharedString, div, prelude::*, px,
};
use gpui_component::input::{Input, InputState};

use super::sync::{
    ClientChoice, ClientConflict, ClientField, SyncAction, SyncConfirm, SyncDraftError, SyncExtras,
    SyncHealth, SyncNoticeKind, SyncPreferences, SyncProblem, SyncRequestError, SyncSnapshot,
    notice_message,
};
use super::{Account, Action, usage_size};
use crate::{
    Workbench,
    routines_live::{format_timestamp_short, now_ms},
    settings::controls::{
        PillTone, card, ghost_btn, group_head, primary_btn, secondary_btn, setting_row,
        status_pill, subpage_header, switch_btn,
    },
    ui::{Theme, col, icon, row},
};

fn capture_control(id: &'static str, control: gpui::Stateful<Div>) -> gpui::Stateful<Div> {
    #[cfg(feature = "visual-tests")]
    let control = control.relative().child(
        gpui::canvas(
            move |bounds, _, _| crate::visual_tests::record_target(id, bounds),
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0(),
    );
    #[cfg(not(feature = "visual-tests"))]
    let _ = id;
    control
}

fn problem_message(t: Theme, problem: SyncProblem) -> &'static str {
    match problem {
        SyncProblem::ResetCancelled => t.tr(
            "The vault changed or confirmation expired. No reset was sent. Sync is paused on this computer.",
            "加密库状态已变化或确认已过期，未发出重置请求。本机同步已暂停。",
        ),
        SyncProblem::ResetLocal => t.tr(
            "Cloud reset succeeded, but local cleanup failed. Sync is paused. Check this computer’s sync state before continuing.",
            "云端已重置，但本机同步信息未能清理。同步已暂停，请核对本机状态再继续。",
        ),
        SyncProblem::ResetUnknown => t.tr(
            "The reset result is unknown. Sync is paused and the local key is intact. Check the vault before trying again.",
            "无法确认云端是否已重置。本机同步已暂停并保留原密钥，请先核对云端状态。",
        ),
        SyncProblem::Network => t.tr(
            "Could not reach the sync service. Check your connection or proxy, then try again.",
            "无法连接同步服务，请检查网络或代理后重试。",
        ),
        SyncProblem::Storage => t.tr(
            "Could not read or save local encrypted sync data on this computer.",
            "无法读取或写入本机加密同步数据，请检查系统存储后重试。",
        ),
        SyncProblem::Account => t.tr(
            "Could not verify your Kettu account session. Refresh Account or sign in again.",
            "未能验证当前 Kettu 账号会话，请刷新账号状态或重新登录。",
        ),
        SyncProblem::Key => t.tr(
            "Could not verify the sync key or recovery code. Check the code and try again.",
            "同步密钥或恢复码验证失败，请确认后重试。",
        ),
        SyncProblem::VaultNotEmpty => t.tr(
            "Your cloud vault already contains encrypted data. Restore with your existing recovery code instead of creating a new key.",
            "云端密文库中已有数据，不能新建密钥覆盖；请使用已有恢复码在本机恢复。",
        ),
        SyncProblem::Generation => t.tr(
            "Another device reset the vault. Sync stopped to protect your local data.",
            "其他设备已重置加密库。为保护本机数据，同步已停止。",
        ),
        SyncProblem::Review => t.tr("Review the pending changes below to finish syncing.","请复核下方待处理的变更以完成同步。"),
        SyncProblem::Conflict => t.tr(
            "Remote preferences changed during sync. Refresh status and try syncing again.",
            "同步期间远端偏好发生冲突，请刷新状态后重试。",
        ),
        SyncProblem::Clipboard => t.tr(
            "Could not write the recovery code to the system clipboard on this computer.",
            "无法将恢复码写入当前系统剪贴板，请重试。",
        ),
        SyncProblem::Sync => t.tr(
            "Manual preference sync did not finish. Existing preferences are unchanged; try again.",
            "常用偏好同步未能完成，现有设置未受损，请稍后重试。",
        ),
        SyncProblem::Permissions => t.tr(
            "Permission denied for local encrypted sync storage on this computer.",
            "本机缺少访问加密同步存储所需的权限，请检查系统授权后重试。",
        ),
    }
}

fn request_error_message(t: Theme, err: SyncRequestError) -> &'static str {
    match err {
        SyncRequestError::SessionBusy => t.tr(
            "Another sync action is still running on this host. Wait a moment and refresh status.",
            "本机宿主仍有另一项同步操作正在执行，请稍候并刷新状态。",
        ),
        SyncRequestError::OperationRestricted => t.tr(
            "This sync action is restricted under the current account or cloud state. Refresh status to inspect.",
            "当前账号或云服务状态下不允许此同步操作，请刷新状态查看。",
        ),
        SyncRequestError::AuthRequired => t.tr(
            "Sign in to your Kettu account first, then try again.",
            "请先登录 Kettu 账号后再重试。",
        ),
        SyncRequestError::Conflict => t.tr(
            "Sync state changed before this action ran. Refresh status and try again.",
            "同步状态在操作执行前已变化，请刷新状态后重试。",
        ),
        SyncRequestError::InvalidRequest => t.tr(
            "Sync state changed before the request ran. Refresh status and try again.",
            "同步状态在提交前已变化，请刷新状态后重试。",
        ),
        SyncRequestError::Unsupported => t.tr(
            "This host does not support the selected sync operation.",
            "当前本机宿主不支持此同步操作。",
        ),
        SyncRequestError::RequestFailed => t.tr(
            "Sync request failed. Refresh status or try again.",
            "同步请求失败，请刷新状态或重试。",
        ),
        SyncRequestError::InvalidResponse => t.tr(
            "Received an unexpected sync status response from the local host. Refresh status to retry.",
            "收到来自本机宿主的异常同步响应，请刷新状态重试。",
        ),
    }
}

fn draft_error_message(t: Theme, err: SyncDraftError) -> &'static str {
    match err {
        SyncDraftError::Empty => t.tr(
            "Enter or paste your recovery code before confirming.",
            "请先输入或粘贴恢复码后再确认。",
        ),
        SyncDraftError::InvalidFormat => t.tr(
            "Recovery code contains invalid characters or length. Paste the code again.",
            "恢复码格式或长度无效，请重新粘贴。",
        ),
    }
}

fn busy_label(t: Theme, action: SyncAction) -> &'static str {
    match action {
        SyncAction::Status => t.tr("Checking local sync status…", "正在检查本机同步状态…"),
        SyncAction::ResetReview => t.tr("Checking the cloud vault…", "正在检查云端加密库…"),
        SyncAction::ResetVault => t.tr("Resetting the cloud vault…", "正在重置云端加密库…"),
        SyncAction::Handoff(..) => t.setting("sync.dialogs.key.waitingConfirm"),
        SyncAction::EnableFresh(_) => t.tr(
            "Creating a key and starting encrypted sync…",
            "正在创建密钥并开启加密同步…",
        ),
        SyncAction::Create => t.tr("Creating local sync key…", "正在创建本机同步密钥…"),
        SyncAction::Copy => t.tr("Copying recovery code…", "正在复制恢复码到系统剪贴板…"),
        SyncAction::Restore => t.tr("Verifying and restoring key…", "正在验证并恢复同步密钥…"),
        SyncAction::Configure(_) => t.tr("Saving sync preferences…", "正在保存同步设置…"),
        SyncAction::Review(..) | SyncAction::Gate(..) => {
            t.tr("Checking reviewed changes…", "正在核对已确认的变更…")
        }
        SyncAction::SyncNow => t.setting("sync.status.syncing"),
        SyncAction::Rollback(_) => t.tr("Restoring local snapshot…", "正在恢复本机快照…"),
    }
}

fn masked_input_box(
    t: Theme,
    state: &Entity<InputState>,
    invalid: bool,
    cx: &mut Context<Workbench>,
) -> gpui::Stateful<Div> {
    use gpui::Focusable as _;
    let focus = state.read(cx).focus_handle(cx);
    // Use a masked input, including for IME and clipboard actions. Textarea
    // mode cannot mask input, so give the field the same padded hit area.
    div()
        .id("sync-restore-field")
        .aria_label(t.setting("sync.dialogs.key.restoreLabel"))
        .aria_description(t.tr(
            "Your recovery code is masked and cleared after submission.",
            "恢复码输入时已遮罩，提交后立即清空。",
        ))
        .h(px(76.))
        .px(px(11.))
        .py(px(9.))
        .rounded(px(8.))
        .bg(t.c("bg-surface"))
        .shadow(vec![
            gpui::BoxShadow::new(
                px(0.),
                px(0.),
                if invalid {
                    t.c("danger")
                } else {
                    t.c("border-strong")
                },
            )
            .spread_radius(px(0.5))
            .inset(),
        ])
        .in_focus(|s| {
            s.shadow(vec![
                gpui::BoxShadow::new(px(0.), px(0.), t.c("control-on"))
                    .spread_radius(px(1.5))
                    .inset(),
            ])
        })
        .font_family("JetBrains Mono")
        .cursor_text()
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            focus.focus(window, cx);
            cx.stop_propagation();
        })
        .child(
            Input::new(state)
                .appearance(false)
                .bordered(false)
                .focus_bordered(false)
                .px_0()
                .py_0()
                .w_full()
                .line_height(px(18.))
                .text_size(px(t.ui - 0.5))
                .text_color(t.c("text-primary")),
        )
}

fn info_banner(
    t: Theme,
    glyph: &'static str,
    fill: &'static str,
    ink: &'static str,
    text: String,
    action: Option<AnyElement>,
) -> Div {
    let body = row()
        .flex_1()
        .min_w_0()
        .gap(px(8.))
        .items_start()
        .child(div().pt(px(2.)).child(icon(glyph, 14., t.c(ink))))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(t.ui - 1.))
                .line_height(px(17.))
                .text_color(t.c(ink))
                .child(SharedString::from(text)),
        );
    row()
        .mx(px(16.))
        .mb(px(12.))
        .px(px(12.))
        .py(px(10.))
        .gap(px(10.))
        .justify_between()
        .flex_wrap()
        .rounded(px(9.))
        .bg(t.c(fill))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(body)
        .when_some(action, |el, act| el.child(div().flex_shrink_0().child(act)))
}

fn client_review(
    t: Theme,
    review: &ClientConflict,
    can_choose: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let names = review
        .fields
        .iter()
        .map(|field| match field {
            ClientField::Language => t.setting("general.language.name"),
            ClientField::DefaultAgent => t.setting("general.defaultAgent.name"),
            ClientField::SendKey => t.setting("general.sendKey.name"),
            ClientField::Theme => t.setting("appearance.theme.name"),
            ClientField::ColorTheme => t.tr("Color theme", "配色主题"),
            ClientField::ThemeMix => t.tr("Theme mix", "主题混搭"),
            ClientField::EffortStyle => t.setting("appearance.effortStyle.name"),
            ClientField::EffortGlow => t.setting("appearance.effortGlow.name"),
            ClientField::TextSize => t.setting("appearance.textSize.name"),
            ClientField::CodeSize => t.setting("appearance.codeSize.name"),
            ClientField::ConversationWidth => t.setting("appearance.conversationWidth.name"),
            ClientField::Zoom => t.setting("appearance.zoom.name"),
            ClientField::ReduceMotion => t.setting("appearance.reduceMotion.name"),
            ClientField::TokenUnit => t.tr("Usage units", "用量单位"),
            ClientField::Indicators => t.tr("Usage indicators", "用量指示器"),
        })
        .collect::<Vec<_>>()
        .join(if t.zh { "、" } else { ", " });
    let msg = if t.zh {
        format!("本机与云端的跨端偏好不一致。请核对以下项目并选择保留哪一侧的设置。\n{names}")
    } else {
        format!(
            "Your local and cloud preferences differ. Review the following items and choose which copy to keep.\n{names}"
        )
    };
    let usage = review.usage;
    let client_only = review.client_only;
    let stage = move |choice| {
        SyncConfirm::SyncNow(SyncExtras {
            client_prefs: true,
            decision: Some(choice),
            usage,
            client_only,
            ..Default::default()
        })
    };
    col()
        .child(info_banner(
            t,
            "AlertCircleIcon",
            "settings-warn-bg",
            "settings-warn-ink",
            msg,
            None,
        ))
        .when(can_choose, |panel| {
            panel.child(
                row()
                    .flex_wrap()
                    .gap(px(8.))
                    .px(px(16.))
                    .pb(px(12.))
                    .child(secondary_btn(
                        t,
                        "sync-client-local",
                        t.tr("Keep this computer’s preferences", "保留本机设置"),
                        None,
                        cx,
                        move |this, window, cx| {
                            this.stage_live_sync_confirm(stage(ClientChoice::Local), window, cx)
                        },
                    ))
                    .child(secondary_btn(
                        t,
                        "sync-client-remote",
                        t.tr("Use cloud preferences", "采用云端设置"),
                        None,
                        cx,
                        move |this, window, cx| {
                            this.stage_live_sync_confirm(stage(ClientChoice::Remote), window, cx)
                        },
                    )),
            )
        })
}

fn confirm_panel(t: Theme, confirm: SyncConfirm, cx: &mut Context<Workbench>) -> Div {
    let (title, body, confirm_label, confirm_icon) = match confirm {
        SyncConfirm::EnableFresh(_) => (
            t.setting("sync.onboarding.startFresh"),
            t.tr(
                "Create a key in this empty vault and sync the selected items. New profiles trust paired devices on this account for key transfer and use this computer’s relay preference. Credentials and other domains need separate approval.",
                "确认加密库为空后创建密钥并同步所选内容。新配置默认信任同账号已配对设备的密钥转交，沿用本机的中继热推设置。凭据与其他同步域需另行开启。",
            ),
            t.tr("Enable and sync", "开启并同步"),
            Some("Key01Icon"),
        ),
        SyncConfirm::Create => (
            t.tr("Create local encrypted sync key?", "确认创建本机加密同步密钥？"),
            t.tr(
                "Checks that your cloud vault is empty and creates a local encrypted key on this computer. Existing keys are never overwritten, and nothing syncs automatically.",
                "将先确认云端密文库为空，随后仅在本机创建加密同步密钥；不会覆盖已有密钥，也不会自动上传或同步数据。",
            ),
            t.tr("Confirm create", "确认创建"),
            Some("SquareLock02Icon"),
        ),
        SyncConfirm::Copy => (
            t.tr("Copy recovery code to clipboard?", "确认复制恢复码？"),
            t.tr(
                "Copy the recovery code to your system clipboard and store it safely. Executed by the local host only; no plaintext is shown here.",
                "将恢复码复制至系统剪贴板，请妥善保存。此操作仅在本机宿主执行，不会在界面显示明文。",
            ),
            t.tr("Confirm copy", "确认复制"),
            Some("Copy01Icon"),
        ),
        SyncConfirm::Review(choice,_)=>(
            workspace::label(t,choice),
            workspace::confirm_text(t,choice),
            workspace::label(t,choice),
            Some("Shield01Icon"),
        ),
        SyncConfirm::Rollback(_,SyncExtras{collections:true,..})=>(
            t.tr("Review saved collections?","复核快照中的已选项目？"),
            t.tr("Only selected collections present in the local snapshot are eligible. Review changes before restoring. The cloud vault is unchanged.","仅恢复快照中存在且已勾选的项目。恢复前需要复核变更，云端内容保持不变。"),
            t.tr("Review","复核"),
            Some("RefreshIcon"),
        ),
        SyncConfirm::Rollback(..) => (
            t.tr("Restore this snapshot?", "恢复此快照？"),
            t.tr(
                "Replace this computer’s common preferences with the saved values. The cloud vault is unchanged. Choose any additional preferences to restore from this snapshot.",
                "将本机常用偏好替换为快照中的值，云端内容保持不变。可勾选要一并恢复的其他偏好。",
            ),
            t.tr("Restore snapshot", "恢复快照"),
            Some("RefreshIcon"),
        ),
        SyncConfirm::SyncNow(SyncExtras { decision: Some(ClientChoice::Local), .. }) => (
            t.tr("Keep this computer’s preferences?", "保留本机设置？"),
            t.tr(
                "Sync the reviewed local preferences to the cloud. If either copy has changed you will see a new review.",
                "将上方列出的本机偏好同步至云端。若复核后任一侧发生变化，需重新选择。",
            ),
            t.tr("Keep local", "保留本机"),
            Some("RefreshIcon"),
        ),
        SyncConfirm::SyncNow(SyncExtras { decision: Some(ClientChoice::Remote), .. }) => (
            t.tr("Use cloud preferences?", "采用云端设置？"),
            t.tr(
                "Save a local snapshot, then apply the reviewed cloud preferences. If either copy has changed you will see a new review.",
                "先保存本机快照，再将上方列出的云端偏好应用至本机。若复核后任一侧发生变化，需重新选择。",
            ),
            t.tr("Use cloud", "采用云端"),
            Some("RefreshIcon"),
        ),
        SyncConfirm::Configure(_) => (
            t.tr("Enable these sync settings?", "启用以下同步设置？"),
            t.tr(
                "This choice applies to the current storage backend on this computer. Enabling sync runs it once. Leaving backup-only mode checks Bots again. Relay push exchanges change notices with paired computers.",
                "此选择仅对本机的当前存储后端生效。打开同步总开关会立即同步一次，退出 Bot 仅备份模式会重新核对 Bot。中继热推让配对电脑交换变更通知。",
            ),
            t.tr("Enable", "启用"),
            Some("RefreshIcon"),
        ),
        SyncConfirm::SyncNow(SyncExtras {collections:true,..})=>(
            t.tr("Sync selected items?","同步已选项目？"),
            t.tr("Selected preferences sync in both directions. Review workspace uploads, local changes and deletions before they are applied.","已选偏好会双向同步。工作区的上传、写入和删除操作会在执行前请求复核。"),
            t.tr("Confirm sync","确认同步"),
            Some("RefreshIcon"),
        ),
        SyncConfirm::SyncNow(SyncExtras {client_only:true,..}) => (
            t.tr("Sync cross-device preferences?", "同步跨端偏好？"),
            t.tr("Only the selected client preferences will sync. Desktop settings are excluded.", "仅同步已选的跨端偏好，不同步桌面设置。"),
            t.tr("Confirm sync", "确认同步"),
            Some("RefreshIcon"),
        ),
        SyncConfirm::SyncNow(_) => (
            t.tr("Sync common preferences now?", "确认立即手动同步常用偏好？"),
            t.tr(
                "Sync common General, Appearance, Conversation and Notifications preferences in both directions. The following choices apply only to this sync.",
                "双向同步通用、外观、对话和通知中的常用偏好。以下选项仅对本次同步生效。",
            ),
            t.tr("Confirm sync", "确认同步"),
            Some("RefreshIcon"),
        ),
    };
    col()
        .gap(px(10.))
        .child(
            row()
                .gap(px(6.))
                .child(icon("Shield01Icon", 16., t.c("shell-strong")))
                .child(
                    div()
                        .text_size(px(t.ui - 0.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-strong"))
                        .child(SharedString::from(title.to_owned())),
                ),
        )
        .child(
            div()
                .text_size(px(t.ui - 1.))
                .line_height(px(17.))
                .text_color(t.c("shell-muted"))
                .child(SharedString::from(body.to_owned())),
        )
        .when_some(
            if let SyncConfirm::EnableFresh(starter) = confirm {
                Some(starter)
            } else {
                None
            },
            |panel, starter| panel.child(preferences::starter_choices(t, starter, cx)),
        )
        .when_some(
            if let SyncConfirm::Configure(prefs) = confirm {
                Some(prefs)
            } else {
                None
            },
            |panel, prefs| panel.child(preferences::description(t, prefs)),
        )
        .when_some(
            match confirm {
                SyncConfirm::SyncNow(extras) | SyncConfirm::Rollback(_, extras)
                    if extras.decision.is_none()
                        && !extras.client_only
                        && !extras.collections_only =>
                {
                    Some(extras)
                }
                _ => None,
            },
            |panel, mut extras| {
                let mut option =
                    |id: &'static str,
                     name: &'static str,
                     select: fn(&mut SyncExtras) -> &mut bool| {
                        let enabled = *select(&mut extras);
                        row()
                            .gap(px(12.))
                            .py(px(3.))
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-ink"))
                            .child(div().flex_1().min_w_0().child(name))
                            .child(switch_btn(t, id, enabled, false, cx, move |this, _, cx| {
                                this.change_sync_extras(
                                    confirm,
                                    |target| *select(target) = !enabled,
                                    cx,
                                )
                            }))
                    };
                panel
                    .child(option(
                        "sync-extra-layout",
                        t.tr(
                            "App icon, sidebar pins and page order",
                            "应用图标、侧边栏置顶位置与页面顺序",
                        ),
                        |target| &mut target.layout,
                    ))
                    .child(option(
                        "sync-extra-usage",
                        t.tr(
                            "Usage units, indicators, limits and sidebar display",
                            "用量单位、指示器、额度与侧边栏显示",
                        ),
                        |target| &mut target.usage,
                    ))
                    .child(option(
                        "sync-extra-terminal",
                        t.tr("Terminal font size", "终端字号"),
                        |target| &mut target.terminal,
                    ))
                    .when(matches!(confirm, SyncConfirm::SyncNow(_)), |panel| {
                        panel.child(option(
                            "sync-extra-client-prefs",
                            t.setting("sync.core.clientPrefs.name"),
                            |target| &mut target.client_prefs,
                        ))
                    })
            },
        )
        .child(
            row()
                .flex_wrap()
                .gap(px(8.))
                .child(primary_btn(
                    t,
                    "live-sync-confirm-run",
                    confirm_label,
                    confirm_icon,
                    cx,
                    move |this, window, cx| this.confirm_live_sync_action(confirm, window, cx),
                ))
                .child(ghost_btn(
                    t,
                    "live-sync-confirm-cancel",
                    t.tr("Cancel", "取消"),
                    cx,
                    |this, window, cx| this.dismiss_live_sync_confirm(window, cx),
                )),
        )
}

fn restore_panel(
    t: Theme,
    input: &Entity<InputState>,
    draft_error: Option<SyncDraftError>,
    cx: &mut Context<Workbench>,
) -> Div {
    let enabled = super::sync::restore_ready(&input.read(cx).value());
    col()
        .px(px(14.))
        .py(px(13.))
        .gap(px(10.))
        .rounded(px(10.))
        .bg(t.c("bg-subtle"))
        .shadow(vec![
            gpui::BoxShadow::new(px(0.), px(0.), t.c("border-strong"))
                .spread_radius(px(0.5))
                .inset(),
        ])
        .child(
            div()
                .text_size(px(t.ui - 0.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("text-primary"))
                .child(t.setting("sync.dialogs.key.restoreLabel")),
        )
        .child(masked_input_box(t, input, draft_error.is_some(), cx))
        .when_some(draft_error, |panel, err| {
            panel.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("settings-warn-ink"))
                    .child(draft_error_message(t, err)),
            )
        })
        .child(
            row()
                .flex_wrap()
                .justify_end()
                .gap(px(8.))
                .child(capture_control(
                    if enabled {
                        "sync-restore-enabled"
                    } else {
                        "sync-restore-disabled"
                    },
                    crate::settings::controls::primary_btn_small(
                        t,
                        "live-sync-restore-submit",
                        t.setting("sync.dialogs.key.restoreSubmit"),
                        enabled,
                        cx,
                        |this, window, cx| this.submit_live_sync_restore(window, cx),
                    ),
                )),
        )
}

struct StatusViewInput<'a> {
    remote: bool,
    connected: bool,
    account_loaded: bool,
    cloud: bool,
    signed_in: bool,
    pending: Option<SyncAction>,
    snapshot: Option<&'a SyncSnapshot>,
    has_req_error: bool,
}

fn status_summary(t: Theme, input: StatusViewInput<'_>) -> (&'static str, PillTone, &'static str) {
    if input.remote {
        return (
            t.tr(
                "Manage cloud sync on this computer. Remote workspaces cannot run sync or clipboard actions.",
                "请在本机管理云同步。远端工作区无法执行同步或剪贴板操作。",
            ),
            PillTone::Warning,
            t.tr("Local only", "仅本机可用"),
        );
    }
    if !input.connected {
        return (
            t.tr(
                "Local host is disconnected. Reconnect before checking or syncing preferences.",
                "本机宿主已断开连接，请先恢复连接后再查看或同步偏好。",
            ),
            PillTone::Warning,
            t.tr("Disconnected", "已断开"),
        );
    }
    if !input.account_loaded {
        return (
            t.tr(
                "Loading Kettu account status from this computer…",
                "正在从本机读取 Kettu 账号状态…",
            ),
            PillTone::Neutral,
            t.tr("Loading…", "载入中…"),
        );
    }
    if !input.cloud {
        return (
            t.tr(
                "Kettu cloud is off in Account. Common preferences stay strictly on this computer.",
                "已在「账号」中关闭 Kettu 云服务，常用偏好仅保存在此电脑，不会联网上传。",
            ),
            PillTone::Neutral,
            t.tr("Cloud off", "云服务已关闭"),
        );
    }
    if !input.signed_in {
        return (
            t.tr(
                "Sign in on the Account page to use Kettu Cloud, or select another available storage backend.",
                "登录 Kettu 账号即可使用官方云服务，也可选择其他可用的存储后端。",
            ),
            PillTone::Neutral,
            t.tr("Not signed in", "未登录"),
        );
    }
    if let Some(action) = input.pending {
        return (
            busy_label(t, action),
            PillTone::Accent,
            t.tr("Working…", "处理中…"),
        );
    }
    if input.has_req_error {
        return (
            t.tr(
                "The last sync request failed. Review the error below and retry or refresh status.",
                "上次同步请求失败，请查看下方错误说明后重试或刷新状态。",
            ),
            PillTone::Warning,
            t.tr("Error", "异常"),
        );
    }
    match input.snapshot.map(|s| s.state) {
        Some(SyncHealth::CloudOff) => (
            t.tr(
                "Kettu cloud is off. Nothing is uploaded or synced.",
                "Kettu 云服务已关闭，不会上传或同步任何偏好。",
            ),
            PillTone::Neutral,
            t.tr("Cloud off", "云服务已关闭"),
        ),
        Some(SyncHealth::SignedOut) => (
            t.tr(
                "No signed-in Kettu account on this host.",
                "本机宿主当前未登录 Kettu 账号。",
            ),
            PillTone::Neutral,
            t.tr("Not signed in", "未登录"),
        ),
        Some(SyncHealth::Unavailable) => (
            t.tr(
                "Sync needs this computer’s system encryption and local storage. Check both before continuing.",
                "当前电脑的系统加密或本机存储不可用，请检查后再继续同步。",
            ),
            PillTone::Warning,
            t.tr("Unavailable", "不可用"),
        ),
        Some(SyncHealth::NoKey) => (
            t.tr(
                "No sync key is configured on this computer yet. Create a new key for an empty cloud vault, or restore with your recovery code.",
                "此电脑尚未配置同步密钥。云端库为空时可新建本机加密密钥；若已在其他设备启用，请使用恢复码恢复。",
            ),
            PillTone::Accent,
            t.tr("No key", "尚未配置密钥"),
        ),
        Some(SyncHealth::Ready) if input.snapshot.and_then(|s|s.preferences).is_some_and(|p|p.enabled) => (
            if input.snapshot.is_some_and(|s| s.relay_failed) {
                t.tr("Synced, but a paired computer missed the notice. Sync manually there.", "已同步，但有配对电脑未收到通知。请在该电脑上手动同步。")
            } else if input.snapshot.is_some_and(|s|s.relay_available && s.preferences.is_some_and(|p|p.relay_push)) {
                t.tr("Sync enabled. Paired computers can notify this device when the selected settings change.", "同步已开启。已配对电脑可在所选设置发生变化时通知此设备。")
            } else {
                t.tr("Sync enabled. Use Sync now to update the selected preferences.", "同步已开启。点击「立即同步」可更新已选偏好。")
            },
            PillTone::Success,
            t.tr("Enabled","已开启"),
        ),
        Some(SyncHealth::Ready) => (
            t.tr(
                "Sync is off. Choose what to sync and turn it on, or use Sync now for a single run.",
                "同步已关闭。请选择同步范围后开启，或点击「立即同步」执行一次同步。",
            ),
            PillTone::Success,
            t.tr("Ready", "已就绪"),
        ),
        Some(SyncHealth::Error) if input.snapshot.is_some_and(|s|s.problem==Some(SyncProblem::Review))=>(
            t.tr("Check pending changes before they are applied.","请先复核待处理的同步变更。"),PillTone::Warning,t.setting("sync.pending.badgeTodo")
        ),
        Some(SyncHealth::Error) => (
            t.tr(
                "Sync reported a recoverable problem. Check details below to retry or refresh status.",
                "同步返回可恢复错误，请查看下方提示后重试或刷新状态。",
            ),
            PillTone::Warning,
            t.tr("Error", "异常"),
        ),
        None => (
            t.tr(
                "Refresh to check this computer’s sync settings.",
                "刷新以检查本机的同步设置。",
            ),
            PillTone::Neutral,
            t.tr("Not checked", "未检查"),
        ),
    }
}

impl Workbench {
    pub(crate) fn render_live_cloud_sync(&mut self, cx: &mut Context<Self>) -> Div {
        self.load_live_account(cx);
        self.load_sync_backends(cx);
        self.load_live_sync(cx);

        let t = self.theme;
        let row_state = self.settings.row_state();
        let remote = self.is_remote_workspace();
        let connected = self.services_ready();
        let account_loaded = self.live_account.snapshot.is_some();
        let cloud = if self.live_settings.loaded() {
            self.settings.use_kettu_cloud
        } else {
            self.live_account.snapshot.as_ref().is_some_and(|s| s.cloud)
        };
        let signed_in =
            (cloud && self.live_account_signed_in()) || self.live_account.backends.external();
        let cloud = cloud || self.live_account.backends.external();

        let pending = self.live_account.sync.pending_action();
        let snapshot = self.live_account.sync.snapshot().cloned();
        let confirm = self.live_account.sync.confirm();
        let restore_open = self.live_account.sync.restore_open();

        let req_error = self.live_account.sync.request_error();
        let notice = self.live_account.sync.notice();
        let copied_notice = self.live_account.sync.copied_notice();

        let status = StatusViewInput {
            remote,
            connected,
            account_loaded,
            cloud,
            signed_in,
            pending,
            snapshot: snapshot.as_ref(),
            has_req_error: req_error.is_some(),
        };
        if (self.demo || connected && account_loaded && !remote && !cloud) && !signed_in {
            return intro::render(self, intro::Intro::SignedOut, cx);
        }
        if notice.is_none()
            && self.live_account.pending().is_none()
            && let Some(mode) = intro::mode(&status, self.live_account.account())
        {
            return intro::render(self, mode, cx);
        }
        let (desc, pill_tone, pill_label) = status_summary(t, status);

        let master = snapshot
            .as_ref()
            .filter(|s| s.has_key)
            .and_then(|s| s.preferences.map(|prefs| (s, prefs)));
        let mut main_card = card(t, true).child(match master {
            Some((snap, prefs)) => self.sync_master(snap, prefs, desc, cx),
            None => setting_row(
                t,
                "live-sync-host-state",
                row_state,
                true,
                t.setting("sync.status.masterName"),
                Some(desc),
                status_pill(t, pill_tone, pill_label),
            ),
        });
        if let Some(quota) = snapshot.as_ref().and_then(|s| self.quota_row(s)) {
            main_card = main_card.child(quota);
        }

        if let Some(action) = pending {
            let busy = busy_label(t, action);
            let waiting_note = if action == SyncAction::ResetVault {
                busy.to_owned()
            } else if t.zh {
                format!("{busy} 停止等待仅结束本机界面等待，不会中断宿主已发出的操作。")
            } else {
                format!(
                    "{busy} Stopping here only ends local waiting; an in-flight host action is not aborted."
                )
            };
            main_card = main_card.child(info_banner(
                t,
                "RefreshIcon",
                "bg-subtle",
                "shell-ink",
                waiting_note,
                (action != SyncAction::ResetVault).then(|| {
                    ghost_btn(
                        t,
                        "live-sync-cancel-busy",
                        t.tr("Stop waiting", "停止等待"),
                        cx,
                        |this, window, cx| this.cancel_live_sync(Some(window), cx),
                    )
                    .into_any_element()
                }),
            ));
        } else {
            if let Some(err) = req_error {
                main_card = main_card.child(info_banner(
                    t,
                    "AlertCircleIcon",
                    "settings-warn-bg",
                    "settings-warn-ink",
                    request_error_message(t, err).to_owned(),
                    (!remote && connected).then(|| {
                        secondary_btn(
                            t,
                            "live-sync-retry-status",
                            t.tr("Refresh status", "刷新状态"),
                            Some("RefreshIcon"),
                            cx,
                            |this, window, cx| this.refresh_live_sync_status(window, cx),
                        )
                        .into_any_element()
                    }),
                ));
            } else if let Some(review) = snapshot.as_ref().and_then(|s| s.client_conflict.as_ref())
            {
                main_card = main_card.child(client_review(
                    t,
                    review,
                    !remote
                        && connected
                        && signed_in
                        && cloud
                        && confirm.is_none()
                        && !restore_open,
                    cx,
                ));
            } else if let Some(problem) = snapshot.as_ref().and_then(|s| s.problem) {
                main_card = main_card.child(info_banner(
                    t,
                    "AlertCircleIcon",
                    "settings-warn-bg",
                    "settings-warn-ink",
                    problem_message(t, problem).to_owned(),
                    (!remote && connected).then(|| {
                        secondary_btn(
                            t,
                            "live-sync-problem-refresh",
                            t.tr("Refresh status", "刷新状态"),
                            Some("RefreshIcon"),
                            cx,
                            |this, window, cx| this.refresh_live_sync_status(window, cx),
                        )
                        .into_any_element()
                    }),
                ));
            } else if let Some(kind) = notice {
                let show = !matches!(kind, SyncNoticeKind::CopiedToClipboard) || copied_notice;
                if show {
                    let (glyph, fill, ink) = match kind {
                        SyncNoticeKind::Cancelled(_) => {
                            ("InformationCircleIcon", "bg-subtle", "shell-muted")
                        }
                        _ => ("CheckmarkCircle02Icon", "success-tint", "success"),
                    };
                    main_card = main_card.child(info_banner(
                        t,
                        glyph,
                        fill,
                        ink,
                        notice_message(t, kind),
                        None,
                    ));
                }
            }
        }

        // Dynamic user action bar based on current real state.
        let mut actions: Vec<AnyElement> = Vec::new();
        if pending.is_none() && confirm.is_none() && !restore_open {
            if !connected && self.live.is_some() && !remote {
                actions.push(
                    secondary_btn(
                        t,
                        "live-sync-reconnect-host",
                        t.tr("Retry connection", "重新连接"),
                        Some("RefreshIcon"),
                        cx,
                        |this, window, cx| {
                            if this.services_ready() {
                                this.load_live_account(cx);
                                this.refresh_live_sync_status(window, cx);
                            } else {
                                this.retry_live(this.active, window, cx);
                            }
                        },
                    )
                    .into_any_element(),
                );
            } else if connected && !remote {
                if !account_loaded && self.live_account.failed {
                    actions.push(
                        secondary_btn(
                            t,
                            "live-sync-reload-account",
                            t.tr("Refresh account", "刷新账号"),
                            Some("RefreshIcon"),
                            cx,
                            |this, _, cx| this.refresh_live_account_from_sync(cx),
                        )
                        .into_any_element(),
                    );
                } else if !cloud || !signed_in {
                    if cloud && let Some(account) = self.live_account.account() {
                        match account {
                            Account::SignedOut { .. } if self.live_account.pending().is_none() => {
                                actions.push(
                                    primary_btn(
                                        t,
                                        "sync-sign-in",
                                        t.setting("sync.free.signInAction"),
                                        None,
                                        cx,
                                        |this, _, cx| this.request_account(Action::SignIn, cx),
                                    )
                                    .into_any_element(),
                                );
                            }
                            Account::SigningIn => {
                                actions.push(
                                    ghost_btn(
                                        t,
                                        "sync-cancel-sign-in",
                                        t.setting("account.cancel"),
                                        cx,
                                        |this, _, cx| this.request_account(Action::Cancel, cx),
                                    )
                                    .into_any_element(),
                                );
                            }
                            _ => {}
                        }
                    }
                    actions.push(
                        secondary_btn(
                            t,
                            "live-sync-go-account",
                            t.tr("Open Account", "前往账号设置"),
                            None,
                            cx,
                            |this, window, cx| this.leave_live_cloud_sync(window, cx),
                        )
                        .into_any_element(),
                    );
                } else {
                    match snapshot.as_ref() {
                        Some(snap)
                            if !snap.has_key
                                && matches!(snap.state, SyncHealth::NoKey | SyncHealth::Error) =>
                        {
                            if snap.problem == Some(SyncProblem::VaultNotEmpty) {
                                actions.push(
                                    primary_btn(
                                        t,
                                        "live-sync-restore-primary",
                                        t.setting("sync.onboarding.restoreWithCode"),
                                        Some("SquareLock02Icon"),
                                        cx,
                                        |this, window, cx| this.open_live_sync_restore(window, cx),
                                    )
                                    .into_any_element(),
                                );
                            } else {
                                actions.push(
                                    primary_btn(
                                        t,
                                        "live-sync-create",
                                        t.setting("sync.onboarding.startFresh"),
                                        Some("SquareLock02Icon"),
                                        cx,
                                        |this, window, cx| {
                                            this.stage_live_sync_confirm(
                                                SyncConfirm::Create,
                                                window,
                                                cx,
                                            )
                                        },
                                    )
                                    .into_any_element(),
                                );
                                actions.push(
                                    secondary_btn(
                                        t,
                                        "live-sync-restore",
                                        t.setting("sync.onboarding.restoreWithCode"),
                                        None,
                                        cx,
                                        |this, window, cx| this.open_live_sync_restore(window, cx),
                                    )
                                    .into_any_element(),
                                );
                            }
                        }
                        _ => {}
                    }
                    if master.is_none() {
                        actions.push(
                            ghost_btn(
                                t,
                                "live-sync-refresh-status",
                                t.tr("Refresh status", "刷新状态"),
                                cx,
                                |this, window, cx| this.refresh_live_sync_status(window, cx),
                            )
                            .into_any_element(),
                        );
                    }
                }
            }
        }

        if !actions.is_empty() {
            main_card = main_card.child(
                row()
                    .px(px(16.))
                    .py(px(12.))
                    .gap(px(8.))
                    .flex_wrap()
                    .border_t(px(0.5))
                    .border_color(t.c("border-subtle"))
                    .children(actions),
            );
        }

        let mut crypto_card = card(t, false);
        let has_crypto = !remote && cloud && signed_in && snapshot.is_some();
        if !remote
            && cloud
            && signed_in
            && let Some(snap) = snapshot.as_ref()
        {
            crypto_card = crypto_card.child(setting_row(
                t,
                "live-sync-key-state",
                row_state,
                true,
                t.setting("sync.crypto.keyName"),
                Some(if snap.has_key {
                    t.tr(
                        "Stored in this computer’s encrypted keystore. Never displayed in plain text.",
                        "已保存在本机系统加密存储中，界面不会显示明文密钥或恢复码。",
                    )
                } else {
                    t.tr(
                        "No local key is saved yet. Create a new key or restore an existing one.",
                        "本机尚无同步密钥，可新建密钥或使用已有恢复码恢复。",
                    )
                }),
                if snap.has_key {
                    self.sync_key_actions(snap,cx)
                } else {
                    status_pill(t,PillTone::Neutral,t.tr("Not set","未配置"))
                },
            ));

            if let Some(transfer) = self.handoff_panel(snap, cx) {
                main_card = main_card.child(transfer);
            }
            if snap.has_key {
                crypto_card = crypto_card
                    .child(setting_row(
                        t,
                        "auto-trust-handoff",
                        row_state,
                        false,
                        t.setting("sync.crypto.autoTrustHandoffName"),
                        Some(t.setting("sync.crypto.autoTrustHandoffDesc")),
                        self.preference_control(Choice::AutoTrust, div(), cx),
                    ))
                    .child(setting_row(
                        t,
                        "require-executable-gate",
                        row_state,
                        false,
                        t.setting("sync.crypto.executableGateName"),
                        Some(t.setting("sync.crypto.executableGateDesc")),
                        self.preference_control(Choice::ExecutableGate, div(), cx),
                    ));
            }

            if snap.backup_count.is_some() {
                let revision = snap.revision;
                let details = t
                    .setting("sync.crypto.snapshotsDesc")
                    .replace("{{max}}", &MAX_BACKUPS.to_string());
                crypto_card = crypto_card.child(setting_row(
                    t,
                    "live-sync-backups",
                    row_state,
                    false,
                    t.setting("sync.crypto.snapshotsName"),
                    Some(&details),
                    secondary_btn(
                        t,
                        "sync-manage-snapshots",
                        t.setting("sync.crypto.manageSnapshots"),
                        None,
                        cx,
                        move |this, window, cx| {
                            this.open_sync_review(DialogKind::Conflicts, revision, window, cx)
                        },
                    ),
                ));
            }
        }

        let scope_card = card(t, false)
            .child(setting_row(
                t,
                "live-sync-scope-included",
                row_state,
                true,
                t.setting("sync.core.settings.name"),
                Some(t.tr(
                    "General, Appearance, Conversation and Notifications. You can include layout, usage display and terminal font size for each sync.",
                    "通用、外观、对话和通知中的常用偏好。每次确认同步时可额外选择布局、用量显示和终端字号。",
                )),
                self.preference_control(Choice::Settings, status_pill(t, PillTone::Accent, t.tr("Unavailable", "暂不可用")), cx),
            ))
            .children(snapshot.as_ref().map(|s|self.collection_rows(s,false,cx)).unwrap_or_default())
            .child(setting_row(
                t,
                "live-sync-scope-client-prefs",
                row_state,
                false,
                t.setting("sync.core.clientPrefs.name"),
                Some(t.setting("sync.core.clientPrefs.description")),
                self.preference_control(Choice::Client, status_pill(t, PillTone::Neutral, t.tr("Unavailable", "暂不可用")), cx),
            ))
            .children(self.extra_preference_rows(cx));
        let pending_group = snapshot.as_ref().filter(|_| has_crypto).and_then(|snap| {
            workspace::pending(
                t,
                row_state,
                snap,
                connected && pending.is_none() && confirm.is_none() && !restore_open,
                cx,
            )
        });

        col()
            .child(intro::header(t, cx))
            .when(master.is_none(), |page| {
                page.child(group_head(
                    t,
                    if signed_in {
                        t.setting("sync.status.group")
                    } else {
                        t.setting("sections.account")
                    },
                    None,
                    None,
                    None,
                ))
            })
            .child(main_card)
            .when_some(pending_group, |page, group| page.child(group))
            .when(
                has_crypto && snapshot.as_ref().is_some_and(|s| s.has_key),
                |page| {
                    page.child(group_head(
                        t,
                        t.setting("sync.core.group"),
                        Some(12),
                        None,
                        Some(t.setting("sync.core.description")),
                    ))
                    .child(scope_card)
                    .child(group_head(
                        t,
                        t.setting("sync.optional.group"),
                        None,
                        None,
                        Some(t.setting("sync.optional.description")),
                    ))
                    .child(
                        card(t, false).children(
                            snapshot
                                .as_ref()
                                .map(|s| self.collection_rows(s, true, cx))
                                .unwrap_or_default(),
                        ),
                    )
                },
            )
            .when(has_crypto, |page| {
                page.child(group_head(
                    t,
                    t.setting("sync.crypto.group"),
                    None,
                    None,
                    Some(t.setting("sync.crypto.description")),
                ))
                .child(crypto_card)
            })
            .when(cloud && connected && !remote && signed_in, |page| {
                page.child(self.sync_storage_group(cx))
            })
            .when(self.reset_vault_visible(), |page| {
                self.reset_vault_group(page, cx)
            })
    }
}
