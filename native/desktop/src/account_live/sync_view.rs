//! GPUI view for Settings › Account › Cloud sync (manual common-preference sync).
//! Renders truthful status, explicit confirmations, busy/cancel state, one-time masked
//! recovery code input, recoverable errors, sync counts/timestamps, and honest scope limits.

use gpui::{
    AnyElement, Context, Div, Entity, FontWeight, MouseButton, SharedString, div, prelude::*, px,
};
use gpui_component::input::{Input, InputState};

use super::sync::{
    SyncAction, SyncConfirm, SyncDraftError, SyncHealth, SyncNoticeKind, SyncProblem,
    SyncRequestError, SyncSnapshot, notice_message,
};
use crate::{
    Workbench,
    artifacts_live::format_relative_time,
    routines_live::{format_timestamp_short, now_ms},
    settings::controls::{
        PillTone, card, ghost_btn, group_head, primary_btn, secondary_btn, setting_row,
        status_pill, subpage_header,
    },
    ui::{Theme, col, icon, row},
};

fn problem_message(t: Theme, problem: SyncProblem) -> &'static str {
    match problem {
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
            "The cloud vault generation changed on another device. Manual sync refused a cloud reset to protect your local preferences.",
            "云端密文库代次已变更；为保护本机偏好，手动同步已拒绝接受云端重置。",
        ),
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
            "This local host does not support manual preference sync yet.",
            "当前本机宿主暂不支持手动偏好同步。",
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
        SyncAction::Create => t.tr("Creating local sync key…", "正在创建本机同步密钥…"),
        SyncAction::Copy => t.tr("Copying recovery code…", "正在复制恢复码到系统剪贴板…"),
        SyncAction::Restore => t.tr("Verifying and restoring key…", "正在验证并恢复同步密钥…"),
        SyncAction::SyncNow => t.tr("Syncing common preferences…", "正在手动同步常用偏好…"),
    }
}

fn format_last_sync(t: Theme, last_sync_at: Option<i64>) -> String {
    let Some(ts) = last_sync_at else {
        return t.tr("Never synced", "尚未手动同步").to_owned();
    };
    let short = format_timestamp_short(ts, t);
    let rel = format_relative_time(ts, now_ms(), t);
    format!("{short} · {rel}")
}

fn masked_input_box(t: Theme, state: &Entity<InputState>, invalid: bool) -> Div {
    row()
        .h(px(34.))
        .px(px(10.))
        .rounded(px(8.))
        .bg(t.c("bg-app"))
        .border_1()
        .border_color(if invalid {
            t.c("danger")
        } else {
            t.c("border-default")
        })
        .font_family("JetBrains Mono")
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            Input::new(state)
                .appearance(false)
                .bordered(false)
                .focus_bordered(false)
                .px_0()
                .py_0()
                .w_full()
                .text_size(px(t.ui))
                .text_color(t.c("shell-ink")),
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

fn confirm_panel(t: Theme, confirm: SyncConfirm, cx: &mut Context<Workbench>) -> Div {
    let (title, body, confirm_label, confirm_icon) = match confirm {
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
        SyncConfirm::SyncNow => (
            t.tr("Sync common preferences now?", "确认立即手动同步常用偏好？"),
            t.tr(
                "Runs a one-time two-way sync of allowlisted common preferences (General, Appearance, Conversation, Notifications). Cloud vault resets are refused.",
                "将执行一次安全白名单常用偏好（通用、外观、对话、通知）的双向同步；拒绝云端重置，绝不同步会话或凭据。",
            ),
            t.tr("Confirm sync", "确认同步"),
            Some("RefreshIcon"),
        ),
    };
    col()
        .mx(px(16.))
        .mb(px(12.))
        .p(px(12.))
        .gap(px(8.))
        .rounded(px(9.))
        .bg(t.c("bg-subtle"))
        .border_1()
        .border_color(t.c("border-default"))
        .child(
            row()
                .gap(px(6.))
                .child(icon("Shield01Icon", 14., t.c("shell-strong")))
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
    let mut box_el = col()
        .mx(px(16.))
        .mb(px(12.))
        .p(px(12.))
        .gap(px(8.))
        .rounded(px(9.))
        .bg(t.c("bg-subtle"))
        .border_1()
        .border_color(t.c("border-default"))
        .child(
            row()
                .gap(px(6.))
                .child(icon("SquareLock02Icon", 14., t.c("shell-strong")))
                .child(
                    div()
                        .text_size(px(t.ui - 0.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-strong"))
                        .child(SharedString::from(
                            t.tr("Restore with recovery code", "使用恢复码恢复同步密钥")
                                .to_owned(),
                        )),
                ),
        )
        .child(
            div()
                .text_size(px(t.ui - 1.))
                .line_height(px(17.))
                .text_color(t.c("shell-muted"))
                .child(SharedString::from(
                    t.tr(
                        "One-time masked input. Paste your recovery code manually; it is cleared immediately after submit, verified before saving, and never shown or logged.",
                        "一次性遮罩输入，请手动粘贴恢复码。提交后将立即清空草稿，验证通过后才写入本机加密存储，绝不明文显示或写入日志。",
                    )
                    .to_owned(),
                )),
        )
        .child(masked_input_box(t, input, draft_error.is_some()));

    if let Some(err) = draft_error {
        box_el = box_el.child(
            div()
                .text_size(px(t.ui - 1.))
                .text_color(t.c("settings-warn-ink"))
                .child(SharedString::from(draft_error_message(t, err).to_owned())),
        );
    }

    box_el.child(
        row()
            .flex_wrap()
            .gap(px(8.))
            .child(primary_btn(
                t,
                "live-sync-restore-submit",
                t.tr("Confirm & restore", "确认并恢复"),
                Some("SquareLock02Icon"),
                cx,
                |this, window, cx| this.submit_live_sync_restore(window, cx),
            ))
            .child(ghost_btn(
                t,
                "live-sync-restore-cancel",
                t.tr("Cancel", "取消"),
                cx,
                |this, window, cx| this.dismiss_live_sync_confirm(window, cx),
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
                "Manual preference sync is only available on this computer’s local host. No sync or clipboard actions run on remote workspaces.",
                "手动同步常用偏好仅在连接本机宿主时可用；远端工作区不会执行任何同步或剪贴板操作。",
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
                "Sign in to your official Kettu account on the Account page to enable manual preference sync.",
                "请先在「账号」页登录官方 Kettu 账号，再启用手动同步常用偏好。",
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
                "System encryption or local sync storage is unavailable on this computer. Manual sync cannot run until encryption is available.",
                "当前电脑的系统加密或本机同步存储不可用；在系统加密恢复前无法启用手动同步。",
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
        Some(SyncHealth::Ready) => (
            t.tr(
                "Ready for explicit one-time sync of common preferences. Nothing syncs until you trigger it.",
                "已就绪，可由你逐次手动触发常用偏好双向同步；未手动点击前绝不联网或上传。",
            ),
            PillTone::Success,
            t.tr("Ready", "已就绪"),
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
                "Check local sync status on this computer. This reads local state only and makes no network request.",
                "可检查本机同步状态；状态检查仅读取本机信息，不发起任何外网请求。",
            ),
            PillTone::Neutral,
            t.tr("Not checked", "未检查"),
        ),
    }
}

impl Workbench {
    pub(crate) fn render_live_cloud_sync(&mut self, cx: &mut Context<Self>) -> Div {
        self.load_live_account(cx);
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
        let signed_in = self.live_account_signed_in();

        let pending = self.live_account.sync.pending_action();
        let snapshot = self.live_account.sync.snapshot().cloned();
        let confirm = self.live_account.sync.confirm();
        let restore_open = self.live_account.sync.restore_open();
        let restore_input = self.live_account.sync.restore_input().cloned();
        let draft_error = self.live_account.sync.draft_error();
        let req_error = self.live_account.sync.request_error();
        let notice = self.live_account.sync.notice();
        let copied_notice = self.live_account.sync.copied_notice();

        let (desc, pill_tone, pill_label) = status_summary(
            t,
            StatusViewInput {
                remote,
                connected,
                account_loaded,
                cloud,
                signed_in,
                pending,
                snapshot: snapshot.as_ref(),
                has_req_error: req_error.is_some(),
            },
        );

        let mut main_card = card(t, true).child(setting_row(
            t,
            "account-sync",
            row_state,
            true,
            t.tr("Manual preference sync", "手动同步常用偏好"),
            Some(desc),
            status_pill(t, pill_tone, pill_label),
        ));

        if let Some(action) = pending {
            let busy = busy_label(t, action);
            let waiting_note = if t.zh {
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
                Some(
                    ghost_btn(
                        t,
                        "live-sync-cancel-busy",
                        t.tr("Stop waiting", "停止等待"),
                        cx,
                        |this, window, cx| this.cancel_live_sync(Some(window), cx),
                    )
                    .into_any_element(),
                ),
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

            if let Some(active_confirm) = confirm {
                main_card = main_card.child(confirm_panel(t, active_confirm, cx));
            } else if restore_open && let Some(input) = restore_input.as_ref() {
                main_card = main_card.child(restore_panel(t, input, draft_error, cx));
            }
        }

        // Dynamic user action bar based on current real state.
        let mut actions: Vec<AnyElement> = Vec::new();
        if pending.is_none() && confirm.is_none() && !restore_open {
            if !connected {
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
            } else if !remote {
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
                            if snap.has_key
                                && matches!(snap.state, SyncHealth::Ready | SyncHealth::Error) =>
                        {
                            actions.push(
                                primary_btn(
                                    t,
                                    "live-sync-now",
                                    t.tr("Sync now", "立即手动同步"),
                                    Some("RefreshIcon"),
                                    cx,
                                    |this, window, cx| {
                                        this.stage_live_sync_confirm(
                                            SyncConfirm::SyncNow,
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
                                    "live-sync-copy",
                                    t.tr("Copy recovery code", "复制恢复码"),
                                    Some("Copy01Icon"),
                                    cx,
                                    |this, window, cx| {
                                        this.stage_live_sync_confirm(SyncConfirm::Copy, window, cx)
                                    },
                                )
                                .into_any_element(),
                            );
                        }
                        Some(snap)
                            if !snap.has_key
                                && matches!(snap.state, SyncHealth::NoKey | SyncHealth::Error) =>
                        {
                            if snap.problem == Some(SyncProblem::VaultNotEmpty) {
                                actions.push(
                                    primary_btn(
                                        t,
                                        "live-sync-restore-primary",
                                        t.tr("Restore with recovery code", "使用恢复码恢复"),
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
                                        t.tr("Create sync key", "创建同步密钥"),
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
                                        t.tr("Restore with recovery code", "使用恢复码恢复"),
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

        if !remote
            && cloud
            && signed_in
            && let Some(snap) = snapshot.as_ref()
        {
            main_card = main_card.child(setting_row(
                t,
                "live-sync-key-state",
                row_state,
                false,
                t.tr("Local encryption key", "本机加密同步密钥"),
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
                status_pill(
                    t,
                    if snap.has_key {
                        PillTone::Success
                    } else {
                        PillTone::Neutral
                    },
                    if snap.has_key {
                        t.tr("Stored locally", "已保存")
                    } else {
                        t.tr("Not set", "未配置")
                    },
                ),
            ));

            if snap.has_key || snap.last_sync_at.is_some() {
                let last_text = format_last_sync(t, snap.last_sync_at);
                main_card = main_card.child(setting_row(
                    t,
                    "live-sync-last-run",
                    row_state,
                    false,
                    t.tr("Last manual sync", "上次手动同步"),
                    Some(t.tr(
                        "Updated only when you explicitly run Sync now.",
                        "仅在你手动点击「立即手动同步」后更新。",
                    )),
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-muted"))
                        .child(SharedString::from(last_text)),
                ));
            }

            if snap.pulled.is_some() || snap.pushed.is_some() {
                let pulled = snap.pulled.unwrap_or(0);
                let pushed = snap.pushed.unwrap_or(0);
                let transfer = if t.zh {
                    format!("拉取 {pulled} 项 · 上传 {pushed} 项")
                } else {
                    format!("Pulled {pulled} · Pushed {pushed}")
                };
                main_card = main_card.child(setting_row(
                    t,
                    "live-sync-transfer",
                    row_state,
                    false,
                    t.tr("Last transfer counts", "上次同步数量"),
                    Some(t.tr(
                        "Allowlisted preference entries applied locally or uploaded in the last run.",
                        "上次手动同步中拉取到本机与上传至云端的白名单偏好项数量。",
                    )),
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-muted"))
                        .child(SharedString::from(transfer)),
                ));
            }

            if let Some(backups) = snap.backup_count {
                let label = if t.zh {
                    format!("{backups} 份本机备份")
                } else if backups == 1 {
                    "1 local backup".to_owned()
                } else {
                    format!("{backups} local backups")
                };
                main_card = main_card.child(setting_row(
                    t,
                    "live-sync-backups",
                    row_state,
                    false,
                    t.tr("Local rollback backups", "本机回滚备份"),
                    Some(t.tr(
                        "Snapshots kept locally before applying remote preference changes.",
                        "应用远端偏好变更前在本机保留的增量备份份数。",
                    )),
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-muted"))
                        .child(SharedString::from(label)),
                ));
            }
        }

        let requirements_card = card(t, false)
            .child(setting_row(
                t,
                "live-sync-host-state",
                row_state,
                true,
                t.tr("Host environment", "宿主环境"),
                Some(if remote {
                    t.tr(
                        "Connected to a remote host. Switch to a local workspace to manage sync.",
                        "当前处于远端工作区；仅连接本机宿主时允许管理同步与剪贴板。",
                    )
                } else {
                    t.tr(
                        "Running on this computer’s local host.",
                        "当前运行在本机宿主上。",
                    )
                }),
                status_pill(
                    t,
                    if remote {
                        PillTone::Warning
                    } else {
                        PillTone::Success
                    },
                    if remote {
                        t.tr("Remote", "远端")
                    } else {
                        t.tr("Local", "本机")
                    },
                ),
            ))
            .child(setting_row(
                t,
                "live-sync-cloud-state",
                row_state,
                false,
                t.tr("Kettu cloud", "Kettu 云服务"),
                Some(t.tr(
                    "Manage cloud access and sign-in on the Account page.",
                    "可在上一级「账号」页面管理云服务开关与登录状态。",
                )),
                status_pill(
                    t,
                    if cloud {
                        PillTone::Accent
                    } else {
                        PillTone::Neutral
                    },
                    if cloud {
                        t.tr("On", "已开启")
                    } else {
                        t.tr("Off", "已关闭")
                    },
                ),
            ))
            .child(setting_row(
                t,
                "live-sync-account-state",
                row_state,
                false,
                t.tr("Account status", "账号状态"),
                Some(t.tr(
                    "Official Kettu account sign-in status on this computer.",
                    "此电脑当前的官方 Kettu 账号登录状态。",
                )),
                status_pill(
                    t,
                    if signed_in {
                        PillTone::Success
                    } else {
                        PillTone::Neutral
                    },
                    if signed_in {
                        t.tr("Signed in", "已登录")
                    } else {
                        t.tr("Not signed in", "未登录")
                    },
                ),
            ));

        let scope_card = card(t, false)
            .child(setting_row(
                t,
                "live-sync-scope-included",
                row_state,
                true,
                t.tr("Included preferences", "本次同步内容"),
                Some(t.tr(
                    "Safe allowlisted common preferences only: General, Appearance, Conversation, and Notifications.",
                    "仅同步安全白名单内的常用偏好：通用、外观、对话与通知设置。",
                )),
                status_pill(t, PillTone::Accent, t.tr("Manual only", "仅手动")),
            ))
            .child(setting_row(
                t,
                "live-sync-scope-excluded",
                row_state,
                false,
                t.tr("Not synced", "明确不同步的内容"),
                Some(t.tr(
                    "Sessions, credentials, API keys, plugins, workflows, permissions, themes, skills, roles, memory, and device hosts remain strictly local.",
                    "会话记录、凭据与密钥、插件、工作流、权限、主题、技能、角色、记忆与设备主机配置均仅留在本机，不会被上传或同步。",
                )),
                status_pill(t, PillTone::Neutral, t.tr("Local only", "仅留本机")),
            ))
            .child(setting_row(
                t,
                "live-sync-scope-safety",
                row_state,
                false,
                t.tr("Safety boundaries", "安全边界"),
                Some(t.tr(
                    "Never runs automatically, never overwrites an existing local key, refuses cloud vault resets, and never displays or logs recovery codes.",
                    "绝不自动联网或后台上传，不会覆盖已有本机密钥，拒绝云端重置，且绝不明文展示或写入日志。",
                )),
                status_pill(t, PillTone::Neutral, t.tr("Protected", "受保护")),
            ));

        col()
            .child(subpage_header(
                t,
                "back-from-live-cloud-sync",
                t.tr("Account", "账号"),
                t.tr("Cloud sync", "云同步"),
                t.tr(
                    "Manually sync common preferences on this computer.",
                    "在本机手动同步常用偏好，不自动上传或同步会话与凭据。",
                ),
                cx,
                |this, window, cx| this.leave_live_cloud_sync(window, cx),
            ))
            .child(main_card)
            .child(group_head(
                t,
                t.tr("Requirements", "前提条件"),
                None,
                None,
                None,
            ))
            .child(requirements_card)
            .child(group_head(
                t,
                t.tr("Scope & limits", "同步范围与限制"),
                None,
                None,
                Some(t.tr(
                    "Only common preferences are supported on this path; full workspace domains are not enabled here.",
                    "当前路径仅支持常用偏好手动同步，未启用全量工作区多域同步。",
                )),
            ))
            .child(scope_card)
    }
}
