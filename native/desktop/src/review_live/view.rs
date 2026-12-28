use gpui::{
    BoxShadow, Context, Div, Entity, FontWeight, MouseButton, ObjectFit, Role, div, img,
    prelude::*, px,
};
use gpui_component::input::{Input, InputState};

use crate::{
    Workbench,
    keys::matches_binding,
    ui::{Theme, col, icon, row},
};

use super::{
    CardControls, CardTarget, NoteMode, Review, ReviewAction, ReviewActionStyle, ReviewDecision,
    ReviewDecisionRequest, ReviewKind, ReviewOption, ReviewRisk, ReviewStatus, ReviewUnsupported,
    State, WorkFormChoiceEdit, WorkFormTextEdit, WorkOption,
    genui::{
        self, GenUiButtonVariant, GenUiCard, GenUiDraft, GenUiMode, GenUiSubmitAction,
        GenUiTabScope, active_tab_for, is_submit_action_disabled,
    },
    genui_chart, genui_table,
    html::{self, HtmlCardView, HtmlOpenMode},
    media::MediaEntry,
};

pub(crate) struct RenderOpts<'a> {
    pub session_ix: usize,
    pub msg_ix: usize,
    pub focused: bool,
    pub width: f32,
    pub t: Theme,
    pub code_family: &'static str,
    pub anchor: Option<&'a str>,
    pub live_ready: bool,
}

fn kind_icon(kind: ReviewKind) -> &'static str {
    match kind {
        ReviewKind::Genui | ReviewKind::Decision => "SparklesIcon",
        ReviewKind::SettingsChange => "Settings02Icon",
        ReviewKind::Memory => "AiBrain01Icon",
        ReviewKind::RoutineChange => "TimeScheduleIcon",
        ReviewKind::BotChange
        | ReviewKind::BotTargetAccess
        | ReviewKind::BotSshAccess
        | ReviewKind::BotChannelReply
        | ReviewKind::BotDelivery
        | ReviewKind::BotWorkRequest
        | ReviewKind::BotHandoff
        | ReviewKind::BotHandoffResult
        | ReviewKind::BotDispatch
        | ReviewKind::BotReceipt
        | ReviewKind::BotNotice
        | ReviewKind::BotEvent => "BotIcon",
        ReviewKind::ProjectMcp | ReviewKind::McpChange | ReviewKind::ProjectHooks => {
            "PlugSocketIcon"
        }
        ReviewKind::ExtensionChange | ReviewKind::MarketPublish => "PackageIcon",
        ReviewKind::Artifact => "Layers01Icon",
        ReviewKind::ControlAsk | ReviewKind::BrowserOrigin => "BrowserIcon",
        ReviewKind::ProblemReport => "AlertCircleIcon",
        ReviewKind::Git => "GitBranchIcon",
        ReviewKind::SurfaceAccess
        | ReviewKind::DeviceAccess
        | ReviewKind::ComputerApp
        | ReviewKind::ComputerSetup
        | ReviewKind::FileAccess
        | ReviewKind::SshAccess
        | ReviewKind::SshExec
        | ReviewKind::SshAlert
        | ReviewKind::PluginDenial => "Shield01Icon",
        ReviewKind::Takeover | ReviewKind::TaskDelivery | ReviewKind::RemoteDelegation => {
            "SparklesIcon"
        }
        ReviewKind::Unknown => "InformationCircleIcon",
    }
}

fn kind_label(kind: ReviewKind, t: Theme) -> &'static str {
    match kind {
        ReviewKind::Genui => t.tr("Interactive", "交互卡片"),
        ReviewKind::Decision => t.tr("Decision", "方案决策"),
        ReviewKind::SettingsChange => t.tr("Settings", "设置变更"),
        ReviewKind::Memory => t.tr("Memory", "记忆"),
        ReviewKind::RoutineChange => t.tr("Routine", "自动化"),
        ReviewKind::BotChange => t.tr("Bot", "机器人变更"),
        ReviewKind::ProjectMcp => t.tr("Project config", "项目配置"),
        ReviewKind::McpChange => t.tr("MCP", "MCP 服务"),
        ReviewKind::ExtensionChange => t.tr("Extension", "扩展变更"),
        ReviewKind::Artifact => t.tr("Artifact", "产物"),
        ReviewKind::ControlAsk => t.tr("Handoff step", "人工步骤"),
        ReviewKind::SurfaceAccess => t.tr("Surface access", "界面授权"),
        ReviewKind::DeviceAccess => t.tr("Device access", "设备授权"),
        ReviewKind::ComputerApp => t.tr("Computer use", "应用控制"),
        ReviewKind::ComputerSetup => t.tr("Computer setup", "权限配置"),
        ReviewKind::BrowserOrigin => t.tr("Browser site", "站点访问"),
        ReviewKind::FileAccess => t.tr("File access", "文件访问"),
        ReviewKind::ProblemReport => t.tr("Problem report", "问题报告"),
        ReviewKind::ProjectHooks => t.tr("Project hooks", "项目钩子"),
        ReviewKind::BotTargetAccess => t.tr("Bot access", "机器人权限"),
        ReviewKind::BotSshAccess => t.tr("Bot SSH", "机器人 SSH"),
        ReviewKind::SshAccess => t.tr("SSH access", "SSH 租约"),
        ReviewKind::SshExec => t.tr("SSH command", "SSH 命令"),
        ReviewKind::SshAlert => t.tr("SSH alert", "SSH 警报"),
        ReviewKind::MarketPublish => t.tr("Marketplace", "发布审批"),
        ReviewKind::BotChannelReply => t.tr("Channel reply", "渠道回复"),
        ReviewKind::BotDelivery => t.tr("Bot delivery", "机器人交付"),
        ReviewKind::BotWorkRequest => t.tr("Bot request", "工作审批"),
        ReviewKind::Git => t.tr("Git", "Git 里程碑"),
        ReviewKind::Takeover => t.tr("Handover", "交接"),
        ReviewKind::TaskDelivery => t.tr("Task", "任务交付"),
        ReviewKind::BotHandoff => t.tr("Handoff", "机器人交接"),
        ReviewKind::BotHandoffResult => t.tr("Handoff result", "交接结果"),
        ReviewKind::BotDispatch => t.tr("Dispatch", "派发记录"),
        ReviewKind::BotReceipt => t.tr("Bot jobs", "派发任务"),
        ReviewKind::BotNotice => t.tr("Bot trigger", "外部触发"),
        ReviewKind::BotEvent => t.tr("Bot event", "机器人事件"),
        ReviewKind::RemoteDelegation => t.tr("Remote", "跨机委托"),
        ReviewKind::PluginDenial => t.tr("Plugin", "插件拦截"),
        ReviewKind::Unknown => t.tr("Review", "审批记录"),
    }
}

fn status_badge(
    kind: ReviewKind,
    status: ReviewStatus,
    t: Theme,
) -> (&'static str, &'static str, &'static str) {
    if kind == ReviewKind::Genui {
        return match status {
            ReviewStatus::Pending => (t.tr("Waiting", "等待应答"), "Clock01Icon", "attention"),
            ReviewStatus::Applied => (
                t.tr("Submitted", "已提交"),
                "CheckmarkCircle02Icon",
                "success",
            ),
            ReviewStatus::Declined => (t.tr("Dismissed", "已关闭"), "Cancel01Icon", "thread-muted"),
            ReviewStatus::Expired => (t.tr("Expired", "已过期"), "Clock01Icon", "thread-muted"),
            ReviewStatus::Failed => (t.tr("Error", "错误"), "Alert02Icon", "danger"),
            ReviewStatus::Info => (
                t.tr("Interactive", "可交互"),
                "InformationCircleIcon",
                "control-on",
            ),
            ReviewStatus::Undone | ReviewStatus::Ended | ReviewStatus::Unknown => (
                t.tr("Ended", "已结束"),
                "InformationCircleIcon",
                "thread-muted",
            ),
        };
    }
    match status {
        ReviewStatus::Pending => (t.tr("Needs review", "待确认"), "Clock01Icon", "attention"),
        ReviewStatus::Applied => (
            t.tr("Applied", "已应用"),
            "CheckmarkCircle02Icon",
            "success",
        ),
        ReviewStatus::Undone => (
            t.tr("Undone", "已撤销"),
            "ArrowTurnBackwardIcon",
            "thread-muted",
        ),
        ReviewStatus::Declined => (t.tr("Declined", "已拒绝"), "Cancel01Icon", "thread-muted"),
        ReviewStatus::Expired => (t.tr("Expired", "已过期"), "Clock01Icon", "thread-muted"),
        ReviewStatus::Ended => (
            t.tr("Ended", "已结束"),
            "InformationCircleIcon",
            "thread-muted",
        ),
        ReviewStatus::Failed => (t.tr("Failed", "失败"), "Alert02Icon", "danger"),
        ReviewStatus::Info | ReviewStatus::Unknown => (
            t.tr("Recorded", "已记录"),
            "InformationCircleIcon",
            "thread-muted",
        ),
    }
}

fn action_label(review: &Review, decision: ReviewDecision, t: Theme) -> &'static str {
    match decision {
        ReviewDecision::Pick => t.tr("Choose selected", "确认所选方案"),
        ReviewDecision::Revise => t.tr("Ask to revise", "要求修改"),
        ReviewDecision::None => t.tr("None of these", "都不选"),
        ReviewDecision::Change => t.tr("Change", "应用修改"),
        ReviewDecision::Keep => match review.kind {
            ReviewKind::BotChannelReply => t.tr("Keep in Kettu", "仅留在 Kettu"),
            _ => t.tr("Don't change", "保持不变"),
        },
        ReviewDecision::Remember => match review.op.as_deref() {
            Some("forget") => t.tr("Forget", "确认遗忘"),
            Some("update") => t.tr("Update", "确认更新"),
            _ => t.tr("Remember", "确认记住"),
        },
        ReviewDecision::Skip => match review.kind {
            ReviewKind::ProblemReport => t.tr("Don't send", "暂不发送"),
            _ => t.tr("Skip", "跳过"),
        },
        ReviewDecision::Confirm => match (review.kind, review.op.as_deref()) {
            (ReviewKind::ControlAsk, _) => t.tr("Done", "已完成"),
            (ReviewKind::SurfaceAccess, _) => t.tr("Allow", "允许"),
            (ReviewKind::SshAccess, _) => t.tr("Allow", "允许"),
            (ReviewKind::SshExec, Some("pending_rollout")) => t.tr("Continue rollout", "继续发布"),
            (ReviewKind::SshExec, _) => t.tr("Run command", "运行命令"),
            (ReviewKind::BotChannelReply, _) => t.tr("Send reply", "发送回复"),
            (ReviewKind::BotTargetAccess, _) => t.tr("Add as project & allow", "添加为项目并允许"),
            (ReviewKind::BotDelivery, Some("held")) => t.tr("Continue", "继续合并"),
            (ReviewKind::BotDelivery, _) => t.tr("Merge", "合并"),
            (ReviewKind::BotDispatch, Some("approval_timeout")) => t.tr("Restart", "重新启动"),
            (ReviewKind::BotDispatch, _) => t.tr("Dispatch now", "立即派发"),
            (ReviewKind::MarketPublish, Some("unlist")) => t.tr("Unlist", "下架"),
            (ReviewKind::MarketPublish, Some("delete")) => t.tr("Delete listing", "删除发布项"),
            (ReviewKind::MarketPublish, _) => t.tr("Publish", "发布"),
            (ReviewKind::FileAccess, _) => t.tr("Check access", "检查权限"),
            (ReviewKind::ComputerSetup, _) => t.tr("Turn on Computer use", "开启应用控制"),
            (ReviewKind::ProblemReport, _) => t.tr("Send or save report", "发送或保存报告"),
            (ReviewKind::RoutineChange, Some("delete"))
            | (ReviewKind::BotChange, Some("delete")) => t.tr("Delete", "确认删除"),
            (ReviewKind::RoutineChange, Some("run")) => t.tr("Run now", "立即运行"),
            (ReviewKind::ExtensionChange, Some("install")) => t.tr("Install", "确认安装"),
            (ReviewKind::McpChange, Some("add")) => t.tr("Add server", "添加服务"),
            _ => t.tr("Confirm", "确认"),
        },
        ReviewDecision::Decline => match review.kind {
            ReviewKind::BotDelivery => t.tr("Discard", "丢弃更改"),
            ReviewKind::MarketPublish | ReviewKind::FileAccess | ReviewKind::ComputerSetup => {
                t.tr("Not now", "暂不")
            }
            _ => t.tr("Decline", "拒绝"),
        },
        ReviewDecision::Stop => match review.kind {
            ReviewKind::BotDelivery => t.tr("Hold before merge", "合并前暂停"),
            ReviewKind::BotDispatch => t.tr("Stop", "停止任务"),
            _ => t.tr("Stop rollout", "停止发布"),
        },
        ReviewDecision::Use => match (review.kind, review.op.as_deref()) {
            (ReviewKind::SurfaceAccess, _) => t.tr("Allow", "允许"),
            (ReviewKind::SshAccess, _) => t.tr("Allow read-only", "仅允许只读"),
            (ReviewKind::FileAccess, _) => t.tr("Allow this file", "仅允许此文件"),
            (ReviewKind::BotDelivery, _) => t.tr("Push & PR", "推送并创建 PR"),
            (ReviewKind::BotWorkRequest, Some("elicitation_url")) => {
                t.tr("Open in browser & allow", "打开浏览器并允许")
            }
            (ReviewKind::BotTargetAccess, Some("handoff")) => t.tr("Allow handoff", "允许交接"),
            (ReviewKind::BotTargetAccess, _) | (ReviewKind::BotSshAccess, _) => {
                t.tr("Just this once", "仅此一次")
            }
            (ReviewKind::ComputerApp | ReviewKind::DeviceAccess | ReviewKind::BrowserOrigin, _) => {
                t.tr("Allow for session", "仅本会话允许")
            }
            _ => t.tr("Allow listed", "允许以上项"),
        },
        ReviewDecision::All => match (review.kind, review.op.as_deref()) {
            (ReviewKind::BrowserOrigin, _) => t.tr("Always allow site", "始终允许此站点"),
            (ReviewKind::ComputerApp | ReviewKind::DeviceAccess, _) => {
                t.tr("Always allow", "始终允许")
            }
            (ReviewKind::BotTargetAccess, Some("register_project")) => {
                t.tr("Register & allow", "注册并允许")
            }
            (ReviewKind::BotTargetAccess, Some("unregister_project")) => {
                t.tr("Unregister selected", "取消注册所选项")
            }
            (ReviewKind::BotTargetAccess, Some("migrate_project")) => {
                t.tr("Migrate to project grant", "迁移为项目授权")
            }
            (ReviewKind::BotTargetAccess, _) | (ReviewKind::BotSshAccess, _) => {
                t.tr("Add to grants", "加入持久授权")
            }
            _ => t.tr("Allow all", "始终允许此目录"),
        },
        ReviewDecision::Undo => t.tr("Undo", "撤销"),
        ReviewDecision::Open => t.tr("Open artifact", "打开产物"),
        ReviewDecision::Save => t.tr("Save draft", "保存草稿"),
        ReviewDecision::Submit => match (review.kind, review.op.as_deref()) {
            (ReviewKind::BotWorkRequest, Some("questions")) => t.tr("Submit answers", "提交回答"),
            (ReviewKind::BotWorkRequest, Some("elicitation_form")) => {
                t.tr("Submit form", "提交表单")
            }
            _ => t.tr("Submit", "提交"),
        },
        ReviewDecision::Dismiss => t.tr("Dismiss", "关闭"),
    }
}

fn pick_action_label(review: &Review, selected_option: Option<&str>, t: Theme) -> String {
    if let Some(opt) = selected_option.and_then(|id| review.options.iter().find(|o| o.id == id)) {
        if opt.current {
            return t.tr("Keep current and go", "沿用当前方案").to_owned();
        }
        if !opt.letter.is_empty() {
            return if t.zh {
                format!("选 {} 并继续", opt.letter)
            } else {
                format!("Pick {} and go", opt.letter)
            };
        }
    }
    t.tr("Choose selected", "选择方案").to_owned()
}

fn unsupported_text(reason: ReviewUnsupported, t: Theme) -> &'static str {
    match reason {
        ReviewUnsupported::IncompleteScope => t.tr(
            "Full scope cannot be shown safely here, so confirmation is disabled. You can decline safely.",
            "无法在此完整展示全部影响范围，已禁止确认操作；可安全拒绝。",
        ),
        ReviewUnsupported::LegacyClosed => t.tr(
            "Legacy project hooks entry (read-only).",
            "旧版项目钩子记录（仅只读展示）。",
        ),
        ReviewUnsupported::UnsupportedKind | ReviewUnsupported::Unknown => t.tr(
            "Granting or approving is disabled in this view; only safe decline/skip/stop is offered where available.",
            "当前视图已禁用批准/授权，仅在支持时提供安全拒绝、跳过或停止操作。",
        ),
    }
}

fn dynamic_action_label(
    review: &Review,
    decision: ReviewDecision,
    selected_option: Option<&str>,
    controls: Option<&CardControls>,
    cloud_report_ready: Option<bool>,
    t: Theme,
) -> String {
    if decision == ReviewDecision::Pick {
        return pick_action_label(review, selected_option, t);
    }
    if review.kind == ReviewKind::ProblemReport && decision == ReviewDecision::Confirm {
        return match cloud_report_ready {
            Some(true) => t.tr("Send to Kettu", "发送给 Kettu").to_owned(),
            Some(false) => t.tr("Save locally", "保存到本地").to_owned(),
            None => t.tr("Send or save report", "发送或保存报告").to_owned(),
        };
    }
    if review.kind == ReviewKind::BotDelivery
        && decision == ReviewDecision::Confirm
        && let Some(cfg) = review.bot_delivery.as_ref()
        && cfg.waits
        && let Some(base) = cfg.base.as_deref().filter(|s| !s.is_empty())
    {
        return if t.zh {
            format!("合并到 {base}")
        } else {
            format!("Merge into {base}")
        };
    }
    if review.kind == ReviewKind::BotTargetAccess
        && decision == ReviewDecision::All
        && review
            .bot_target
            .as_ref()
            .is_some_and(|cfg| cfg.can_promote_project)
    {
        return t
            .tr("Allow folder permanently", "永久允许此文件夹")
            .to_owned();
    }
    if review.kind == ReviewKind::SshExec
        && decision == ReviewDecision::Confirm
        && let Some(cfg) = review.ssh_exec.as_ref()
        && cfg.phase == "pending_exec"
    {
        let canary = cfg.can_canary
            && controls
                .and_then(|c| c.ssh_canary)
                .unwrap_or(cfg.default_canary);
        if canary {
            let alias = controls
                .and_then(|c| c.ssh_canary_alias.as_deref())
                .filter(|s| !s.is_empty())
                .unwrap_or(&cfg.canary_alias);
            if !alias.is_empty() {
                return if t.zh {
                    format!("先在 {alias} 灰度运行")
                } else {
                    format!("Run canary on {alias}")
                };
            }
        }
        if cfg.target_aliases.len() > 1 {
            let count = cfg.target_aliases.len();
            return if t.zh {
                format!("在全部 {count} 台主机运行")
            } else {
                format!("Run on all {count} hosts")
            };
        }
    }
    action_label(review, decision, t).to_owned()
}

pub(crate) fn error_text(code: &str, t: Theme) -> &'static str {
    match code {
        "permission_already_answered" => {
            t.tr("Already answered elsewhere.", "该请求已在别处处理。")
        }
        "permission_failed" => t.tr(
            "Permission is not granted yet or selection was cancelled.",
            "权限尚未生效或已取消选择，请确认后重试。",
        ),
        "permission_option_missing" | "invalid_permission_option" => t.tr(
            "Choose an available option on this card.",
            "请选择该卡片上的可用选项。",
        ),
        "invalid_permission_note" => t.tr(
            "Notes are only accepted on options that support feedback.",
            "仅支持备注的选项可附加说明。",
        ),
        "invalid_permission_answers" => t.tr(
            "Check your answers and select only listed choices.",
            "请检查回答内容并仅选择列出的选项。",
        ),
        "invalid_permission_form" => t.tr(
            "Check required form fields, types, and ranges before submitting.",
            "请核对必填字段、格式与取值范围后重新提交。",
        ),
        "permission_browser_failed" => t.tr(
            "Approved, but the system browser could not be opened. Ask the agent to send the link again.",
            "已确认，但未能打开系统浏览器，请让智能体重新发起授权。",
        ),
        "conflict" => t.tr(
            "State or version changed since this card was shown.",
            "卡片状态或版本已变化/过期，请以最新状态为准。",
        ),
        "empty_text" => t.tr(
            "Please enter a note explaining the requested revision.",
            "请先填写修改说明后再提交。",
        ),
        "text_too_long" => t.tr(
            "Input exceeds maximum allowed length.",
            "输入内容超过最大允许长度。",
        ),
        "invalid_request" => t.tr(
            "Invalid or incomplete input. Check the fields above.",
            "输入无效或不完整，请检查上方字段。",
        ),
        "not_found" => t.tr(
            "This request or target is no longer available.",
            "该请求或目标已不存在。",
        ),
        "operation_restricted" => t.tr(
            "This action is not allowed in the current state.",
            "当前状态不允许此操作。",
        ),
        "session_busy" => t.tr(
            "Session is busy; try again shortly.",
            "会话正忙，请稍后重试。",
        ),
        "auth_required" => t.tr(
            "Sign-in is required before continuing.",
            "请先完成登录后再试。",
        ),
        "unsupported_op" => t.tr(
            "Interactive HTML window is unavailable on this platform or mode.",
            "当前平台或模式不支持独立 HTML 交互窗口。",
        ),
        "agent_unavailable" => t.tr(
            "Interactive card runtime is currently unavailable.",
            "交互卡片运行环境当前不可用。",
        ),
        "html_result_too_large" => t.tr(
            "Returned card data exceeds allowed size limits and was rejected.",
            "卡片返回的数据超出允许大小限制，已拒绝且未发送。",
        ),
        "html_result_invalid" => t.tr(
            "Returned card data was invalid and was rejected without sending.",
            "卡片返回的数据格式无效，已拒绝且未发送。",
        ),
        "report_save_failed" => t.tr(
            "Could not save the report. Choose a new .zip file.",
            "无法保存报告，请选择一个新的 .zip 文件。",
        ),
        _ => t.tr(
            "Request failed. Check connection and retry.",
            "请求失败，请检查连接后重试。",
        ),
    }
}

fn format_handoff_duration(ms: u64, zh: bool) -> String {
    if ms < 1_000 {
        return format!("{ms}ms");
    }
    let secs = ms / 1_000;
    if secs < 60 {
        return if zh {
            format!("{secs} 秒")
        } else {
            format!("{secs}s")
        };
    }
    let mins = secs / 60;
    let rem = secs % 60;
    if zh {
        if rem == 0 {
            format!("{mins} 分钟")
        } else {
            format!("{mins} 分 {rem} 秒")
        }
    } else if rem == 0 {
        format!("{mins}m")
    } else {
        format!("{mins}m {rem}s")
    }
}

fn format_handoff_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn preview_excerpt(preview: &str, expanded: bool) -> (String, bool) {
    let lines: Vec<&str> = preview.lines().collect();
    if expanded || (lines.len() <= 6 && preview.chars().count() <= 360) {
        return (
            preview.to_owned(),
            lines.len() > 6 || preview.chars().count() > 360,
        );
    }
    let taken: String = lines.into_iter().take(6).collect::<Vec<_>>().join("\n");
    let clipped: String = taken.chars().take(360).collect();
    (format!("{clipped}…"), true)
}

pub(super) fn note_editor(
    input: &Entity<InputState>,
    label: &'static str,
    focused: bool,
    t: Theme,
) -> Div {
    div()
        .w_full()
        .min_w_0()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_key_down(|event, _, cx| {
            let key = &event.keystroke;
            if key.is_ime_in_progress() {
                return;
            }
            if matches!(key.key.as_str(), "pageup" | "pagedown" | "escape")
                || ["Mod+A", "Mod+C", "Mod+Home", "Mod+End"]
                    .iter()
                    .any(|binding| matches_binding(key, binding))
            {
                cx.stop_propagation();
            }
        })
        .child(
            Input::new(input)
                .aria_label(label.to_owned())
                .disabled(!focused)
                .w_full()
                .text_size(px(t.ui))
                .text_color(t.c("text-primary")),
        )
}

struct OptionRowProps<'a> {
    option: &'a ReviewOption,
    selected: bool,
    interactive: bool,
    digest: String,
    view_version: Option<u32>,
    idx: usize,
}

fn render_option_row(
    props: OptionRowProps<'_>,
    state: &State,
    opts: &RenderOpts<'_>,
    cx: &mut Context<Workbench>,
) -> gpui::Stateful<Div> {
    let OptionRowProps {
        option,
        selected,
        interactive,
        digest,
        view_version,
        idx,
    } = props;
    let t = opts.t;
    let key = ((opts.session_ix as u64) << 32) | ((opts.msg_ix as u64) << 8) | (idx as u64);
    let session_ix = opts.session_ix;
    let anchor = opts.anchor.map(str::to_owned);
    let select_anchor = anchor.clone();
    let select_digest = digest.clone();
    let option_id = option.id.clone();
    let select_option_id = option_id.clone();
    let media_entry = opts.anchor.and_then(|a| {
        state.decision_media_for(opts.session_ix, a, &digest, &option.id, view_version)
    });
    let auto_loading_media =
        option.can_load_media && media_entry.is_none() && opts.live_ready && opts.anchor.is_some();
    if auto_loading_media && let Some(auto_anchor) = anchor.clone() {
        let auto_digest = digest.clone();
        let auto_opt_id = option_id.clone();
        let view = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = view.update(cx, |this, cx| {
                this.load_decision_media(
                    session_ix,
                    auto_anchor,
                    auto_digest,
                    auto_opt_id,
                    view_version,
                    cx,
                );
            });
        });
    }
    let can_html_window = html::supports_html_window_platform() && !state.is_remote_workspace();

    row()
        .id(("rv-opt", key))
        .role(Role::Button)
        .aria_label(format!("{} · {}", option.letter, option.label))
        .w_full()
        .min_w_0()
        .gap(px(8.0))
        .px(px(10.0))
        .py(px(8.0))
        .rounded(px(7.0))
        .items_start()
        .bg(if selected {
            t.c("control-on-tint")
        } else {
            t.c("bg-surface")
        })
        .border_1()
        .border_color(if selected {
            t.c("control-on")
        } else {
            t.c("border-subtle")
        })
        .when(interactive, |d| {
            d.cursor_pointer()
                .hover(|s| s.border_color(t.c("border-strong")))
                .when(opts.focused, |b| {
                    b.focusable()
                        .tab_stop(true)
                        .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
                })
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if let Some(a) = select_anchor.clone() {
                        this.select_review_option(
                            session_ix,
                            a,
                            select_digest.clone(),
                            select_option_id.clone(),
                            cx,
                        );
                    }
                }))
        })
        .child(
            row()
                .flex_none()
                .justify_center()
                .size(px(20.0))
                .rounded(px(5.0))
                .bg(if selected {
                    t.c("control-on")
                } else {
                    t.c("bg-subtle")
                })
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if selected {
                    t.c("primary-foreground")
                } else {
                    t.c("text-secondary")
                })
                .child(option.letter.clone()),
        )
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(3.0))
                .child(
                    row()
                        .w_full()
                        .min_w_0()
                        .flex_wrap()
                        .gap(px(6.0))
                        .items_center()
                        .child(
                            div()
                                .min_w_0()
                                .text_size(px(t.ui))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("thread-ink"))
                                .child(option.label.clone()),
                        )
                        .when(option.recommended, |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .px(px(5.0))
                                    .py(px(1.0))
                                    .rounded(px(4.0))
                                    .bg(t.c("control-on-tint"))
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("control-on"))
                                    .child(t.tr("Recommended", "推荐")),
                            )
                        })
                        .when(option.current, |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .px(px(5.0))
                                    .py(px(1.0))
                                    .rounded(px(4.0))
                                    .bg(t.c("bg-subtle"))
                                    .text_size(px(10.5))
                                    .text_color(t.c("text-secondary"))
                                    .child(t.tr("Current", "当前方案")),
                            )
                        }),
                )
                .child(
                    div()
                        .min_w_0()
                        .text_size(px(t.ui - 0.5))
                        .text_color(t.c("text-primary"))
                        .child(option.summary.clone()),
                )
                .when(!option.then.is_empty(), |d| {
                    d.child(
                        div()
                            .min_w_0()
                            .text_size(px(t.ui - 1.0))
                            .text_color(t.c("thread-muted"))
                            .child(format!("{} {}", t.tr("Next:", "后续："), option.then)),
                    )
                })
                .when(
                    option.preview_kind.is_some()
                        || !option.preview_note.is_empty()
                        || option.can_open_artifact
                        || option.can_load_media
                        || option.can_open_html,
                    |d| {
                        let badge_text = option.preview_kind.as_deref().map(|kind| {
                            let label = match kind {
                                "artifact" => t.tr("Artifact", "产物画布"),
                                "image" => t.tr("Image", "图片预览"),
                                "html" => t.tr("HTML", "HTML 预览"),
                                other => other,
                            };
                            if let Some(dims) = option.preview_dims.as_deref() {
                                format!("{label} · {dims}")
                            } else {
                                label.to_owned()
                            }
                        });
                        let can_open = option.can_open_artifact
                            && opts.live_ready
                            && opts.anchor.is_some()
                            && opts.focused;
                        let can_retry_media = option.can_load_media
                            && opts.live_ready
                            && opts.anchor.is_some()
                            && opts.focused
                            && matches!(media_entry, Some(MediaEntry::Failed(_)));
                        let can_open_html = option.can_open_html
                            && can_html_window
                            && opts.live_ready
                            && opts.anchor.is_some()
                            && opts.focused;
                        let open_anchor = anchor.clone();
                        let open_digest = digest.clone();
                        let open_opt_id = option_id.clone();
                        let load_anchor = anchor.clone();
                        let load_digest = digest.clone();
                        let load_opt_id = option_id.clone();
                        let html_anchor = anchor.clone();
                        let html_digest = digest.clone();
                        let html_opt_id = option_id.clone();
                        let open_msg_ix = opts.msg_ix;
                        let open_label = t.tr("Open artifact", "打开产物");
                        let load_label = t.tr("Retry preview", "重试加载预览");
                        let html_label = t.tr("Open HTML preview", "打开 HTML 预览");
                        d.child(
                            col()
                                .w_full()
                                .min_w_0()
                                .gap(px(5.0))
                                .child(
                                    row()
                                        .w_full()
                                        .min_w_0()
                                        .flex_wrap()
                                        .gap(px(6.0))
                                        .items_center()
                                        .when_some(badge_text, |r, text| {
                                            r.child(
                                                div()
                                                    .flex_none()
                                                    .px(px(5.0))
                                                    .py(px(1.0))
                                                    .rounded(px(4.0))
                                                    .bg(t.c("bg-subtle"))
                                                    .text_size(px(10.5))
                                                    .text_color(t.c("text-secondary"))
                                                    .child(text),
                                            )
                                        })
                                        .when(!option.preview_note.is_empty(), |r| {
                                            r.child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .text_size(px(t.ui - 1.5))
                                                    .text_color(
                                                        if option.can_open_artifact
                                                            || option.can_load_media
                                                            || (option.can_open_html
                                                                && can_html_window)
                                                        {
                                                            t.c("thread-muted")
                                                        } else {
                                                            t.c("attention")
                                                        },
                                                    )
                                                    .child(option.preview_note.clone()),
                                            )
                                        })
                                        .when(can_retry_media, |r| {
                                            r.child(
                                                row()
                                                    .id(("rv-opt-media", key))
                                                    .role(Role::Button)
                                                    .aria_label(load_label)
                                                    .flex_none()
                                                    .gap(px(4.0))
                                                    .h(px(22.0))
                                                    .px(px(7.0))
                                                    .rounded(px(5.0))
                                                    .bg(t.c("bg-subtle"))
                                                    .border_1()
                                                    .border_color(t.c("border-default"))
                                                    .cursor_pointer()
                                                    .text_size(px(11.0))
                                                    .text_color(t.c("control-on"))
                                                    .hover(|s| s.border_color(t.c("control-on")))
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        |_, window, cx| {
                                                            window.prevent_default();
                                                            cx.stop_propagation();
                                                        },
                                                    )
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        cx.stop_propagation();
                                                        if let Some(a) = load_anchor.clone() {
                                                            this.load_decision_media(
                                                                session_ix,
                                                                a,
                                                                load_digest.clone(),
                                                                load_opt_id.clone(),
                                                                view_version,
                                                                cx,
                                                            );
                                                        }
                                                    }))
                                                    .child(load_label),
                                            )
                                        })
                                        .when(can_open_html, |r| {
                                            r.child(
                                                row()
                                                    .id(("rv-opt-html", key))
                                                    .role(Role::Button)
                                                    .aria_label(html_label)
                                                    .flex_none()
                                                    .gap(px(4.0))
                                                    .h(px(22.0))
                                                    .px(px(7.0))
                                                    .rounded(px(5.0))
                                                    .bg(t.c("bg-subtle"))
                                                    .border_1()
                                                    .border_color(t.c("border-default"))
                                                    .cursor_pointer()
                                                    .text_size(px(11.0))
                                                    .text_color(t.c("control-on"))
                                                    .hover(|s| s.border_color(t.c("control-on")))
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        |_, window, cx| {
                                                            window.prevent_default();
                                                            cx.stop_propagation();
                                                        },
                                                    )
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        cx.stop_propagation();
                                                        if let Some(a) = html_anchor.clone() {
                                                            this.open_decision_html_preview(
                                                                session_ix,
                                                                a,
                                                                html_digest.clone(),
                                                                html_opt_id.clone(),
                                                                view_version,
                                                                cx,
                                                            );
                                                        }
                                                    }))
                                                    .child(icon(
                                                        "ArrowUpRight01Icon",
                                                        11.5,
                                                        t.c("control-on"),
                                                    ))
                                                    .child(html_label),
                                            )
                                        })
                                        .when(can_open, |r| {
                                            r.child(
                                                row()
                                                    .id(("rv-opt-open", key))
                                                    .role(Role::Button)
                                                    .aria_label(open_label)
                                                    .flex_none()
                                                    .gap(px(4.0))
                                                    .h(px(22.0))
                                                    .px(px(7.0))
                                                    .rounded(px(5.0))
                                                    .bg(t.c("bg-subtle"))
                                                    .border_1()
                                                    .border_color(t.c("border-default"))
                                                    .cursor_pointer()
                                                    .text_size(px(11.0))
                                                    .text_color(t.c("control-on"))
                                                    .hover(|s| s.border_color(t.c("control-on")))
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        |_, window, cx| {
                                                            window.prevent_default();
                                                            cx.stop_propagation();
                                                        },
                                                    )
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        cx.stop_propagation();
                                                        if let Some(a) = open_anchor.clone() {
                                                            this.send_review_decision(
                                                                ReviewDecisionRequest {
                                                                    session_ix,
                                                                    msg_ix: open_msg_ix,
                                                                    anchor: a,
                                                                    digest: open_digest.clone(),
                                                                    decision: ReviewDecision::Open,
                                                                    option_id: Some(
                                                                        open_opt_id.clone(),
                                                                    ),
                                                                    note: None,
                                                                    action_id: None,
                                                                    state: None,
                                                                },
                                                                cx,
                                                            );
                                                        }
                                                    }))
                                                    .child(icon(
                                                        "ArrowUpRight01Icon",
                                                        11.5,
                                                        t.c("control-on"),
                                                    ))
                                                    .child(open_label),
                                            )
                                        }),
                                )
                                .when(
                                    auto_loading_media
                                        || matches!(media_entry, Some(MediaEntry::Loading)),
                                    |c| {
                                        c.child(
                                            div()
                                                .text_size(px(11.0))
                                                .text_color(t.c("thread-muted"))
                                                .child(t.tr("Loading preview…", "正在加载预览…")),
                                        )
                                    },
                                )
                                .when_some(
                                    match media_entry {
                                        Some(MediaEntry::Loaded(image)) => Some(image.clone()),
                                        _ => None,
                                    },
                                    |c, image| {
                                        c.child(
                                            div()
                                                .w_full()
                                                .max_w(px(360.0))
                                                .h(px(176.0))
                                                .rounded(px(6.0))
                                                .overflow_hidden()
                                                .bg(t.c("bg-subtle"))
                                                .border_1()
                                                .border_color(t.c("border-subtle"))
                                                .child(
                                                    img(image)
                                                        .size_full()
                                                        .object_fit(ObjectFit::Contain),
                                                ),
                                        )
                                    },
                                )
                                .when_some(
                                    match media_entry {
                                        Some(MediaEntry::Failed(code)) => Some(code.as_str()),
                                        _ => None,
                                    },
                                    |c, code| {
                                        c.child(
                                            div()
                                                .text_size(px(11.0))
                                                .text_color(t.c("danger"))
                                                .child(error_text(code, t)),
                                        )
                                    },
                                ),
                        )
                    },
                ),
        )
        .when(selected, |d| {
            d.child(div().flex_none().pt(px(2.0)).child(icon(
                "Tick02Icon",
                14.0,
                t.c("control-on"),
            )))
        })
}

struct ActionButtonCtx<'a> {
    review: &'a Review,
    controls: Option<&'a CardControls>,
    cloud_report_ready: Option<bool>,
    selected_option: Option<String>,
}

fn render_action_button(
    ctx: ActionButtonCtx<'_>,
    action: &ReviewAction,
    opts: &RenderOpts<'_>,
    disabled: bool,
    idx: usize,
    cx: &mut Context<Workbench>,
) -> gpui::Stateful<Div> {
    let ActionButtonCtx {
        review,
        controls,
        cloud_report_ready,
        selected_option,
    } = ctx;
    let t = opts.t;
    let label = dynamic_action_label(
        review,
        action.id,
        selected_option.as_deref(),
        controls,
        cloud_report_ready,
        t,
    );
    let pick_missing = action.id == ReviewDecision::Pick && selected_option.is_none();
    let effective_disabled = disabled || pick_missing;
    let (bg, fg, border) = match action.style {
        ReviewActionStyle::Primary => (
            t.c("control-on"),
            t.c("primary-foreground"),
            t.c("control-on"),
        ),
        ReviewActionStyle::Danger => (t.c("danger"), t.c("primary-foreground"), t.c("danger")),
        ReviewActionStyle::Secondary => {
            (t.c("bg-subtle"), t.c("text-primary"), t.c("border-default"))
        }
    };
    let glyph = match action.id {
        ReviewDecision::Undo => Some("ArrowTurnBackwardIcon"),
        ReviewDecision::Open => Some("ArrowUpRight01Icon"),
        ReviewDecision::Revise => Some("RefreshIcon"),
        ReviewDecision::Keep
        | ReviewDecision::Skip
        | ReviewDecision::Decline
        | ReviewDecision::Stop
        | ReviewDecision::None
        | ReviewDecision::Dismiss => Some("Cancel01Icon"),
        _ => Some("Tick02Icon"),
    };
    let key = ((opts.session_ix as u64) << 32) | ((opts.msg_ix as u64) << 8) | (idx as u64);
    let session_ix = opts.session_ix;
    let msg_ix = opts.msg_ix;
    let anchor = opts.anchor.map(str::to_owned);
    let digest = review.digest.clone();
    let decision = action.id;

    row()
        .id(("rv-act", key))
        .role(Role::Button)
        .aria_label(label.clone())
        .gap(px(5.0))
        .h(px(28.0))
        .px(px(10.0))
        .rounded(px(6.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_size(px(t.ui - 0.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .when(effective_disabled, |d| d.opacity(0.45))
        .when(!effective_disabled, |d| {
            d.cursor_pointer()
                .hover(|s| s.opacity(0.9))
                .when(opts.focused, |b| {
                    b.focusable()
                        .tab_stop(true)
                        .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
                })
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    let Some(anchor) = anchor.clone() else {
                        return;
                    };
                    if decision == ReviewDecision::Revise {
                        this.handle_review_revise_click(
                            session_ix,
                            msg_ix,
                            anchor,
                            digest.clone(),
                            window,
                            cx,
                        );
                        return;
                    }
                    let note = if matches!(decision, ReviewDecision::Pick | ReviewDecision::None) {
                        let Some(note) =
                            this.read_optional_review_note(session_ix, &anchor, &digest, cx)
                        else {
                            return;
                        };
                        note
                    } else {
                        None
                    };
                    this.send_review_decision(
                        ReviewDecisionRequest {
                            session_ix,
                            msg_ix,
                            anchor,
                            digest: digest.clone(),
                            decision,
                            option_id: if decision == ReviewDecision::Pick {
                                selected_option.clone()
                            } else {
                                None
                            },
                            note,
                            action_id: None,
                            state: None,
                        },
                        cx,
                    );
                }))
        })
        .when_some(glyph, |d, g| d.child(icon(g, 13.0, fg)))
        .child(label)
}

fn render_work_option_button(
    opt: &WorkOption,
    digest: String,
    opts: &RenderOpts<'_>,
    disabled: bool,
    idx: usize,
    cx: &mut Context<Workbench>,
) -> gpui::Stateful<Div> {
    let t = opts.t;
    let is_reject = opt.kind.starts_with("reject");
    let is_primary = opt.preferred || opt.kind == "allow_once";
    let (bg, fg, border) = if is_reject {
        (t.c("bg-subtle"), t.c("text-primary"), t.c("border-default"))
    } else if is_primary {
        (
            t.c("control-on"),
            t.c("primary-foreground"),
            t.c("control-on"),
        )
    } else {
        (t.c("bg-subtle"), t.c("text-primary"), t.c("border-default"))
    };
    let glyph = if is_reject {
        "Cancel01Icon"
    } else {
        "Tick02Icon"
    };
    let aria = match opt.description.as_deref() {
        Some(desc) if !desc.is_empty() => format!("{} — {desc}", opt.label),
        _ => opt.label.clone(),
    };
    let key = ((opts.session_ix as u64) << 32) | ((opts.msg_ix as u64) << 8) | (idx as u64);
    let session_ix = opts.session_ix;
    let msg_ix = opts.msg_ix;
    let anchor = opts.anchor.map(str::to_owned);
    let option_id = opt.id.clone();
    let needs_note = opt.note;

    row()
        .id(("rv-work-opt", key))
        .role(Role::Button)
        .aria_label(aria)
        .gap(px(5.0))
        .h(px(28.0))
        .px(px(10.0))
        .rounded(px(6.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_size(px(t.ui - 0.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .when(disabled, |d| d.opacity(0.45))
        .when(!disabled, |d| {
            d.cursor_pointer()
                .hover(|s| s.opacity(0.9))
                .when(opts.focused, |b| {
                    b.focusable()
                        .tab_stop(true)
                        .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
                })
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    let Some(anchor) = anchor.clone() else {
                        return;
                    };
                    if needs_note {
                        this.open_review_work_note(
                            session_ix,
                            anchor,
                            digest.clone(),
                            option_id.clone(),
                            window,
                            cx,
                        );
                        return;
                    }
                    this.send_review_decision(
                        ReviewDecisionRequest {
                            session_ix,
                            msg_ix,
                            anchor,
                            digest: digest.clone(),
                            decision: ReviewDecision::Pick,
                            option_id: Some(option_id.clone()),
                            note: None,
                            action_id: None,
                            state: None,
                        },
                        cx,
                    );
                }))
        })
        .child(icon(glyph, 13.0, fg))
        .child(opt.label.clone())
}

fn render_genui_submit_button(
    action: &GenUiSubmitAction,
    digest: String,
    opts: &RenderOpts<'_>,
    disabled: bool,
    idx: usize,
    cx: &mut Context<Workbench>,
) -> gpui::Stateful<Div> {
    let t = opts.t;
    let effective_disabled = disabled;
    let (bg, fg, border) = match action.variant {
        GenUiButtonVariant::Primary => (
            t.c("control-on"),
            t.c("primary-foreground"),
            t.c("control-on"),
        ),
        GenUiButtonVariant::Danger => (t.c("danger"), t.c("primary-foreground"), t.c("danger")),
        GenUiButtonVariant::Ghost => (t.c("bg-surface"), t.c("text-primary"), t.c("border-subtle")),
        GenUiButtonVariant::Subtle | GenUiButtonVariant::SubtleFallback => {
            (t.c("bg-subtle"), t.c("text-primary"), t.c("border-default"))
        }
    };
    let key = ((opts.session_ix as u64) << 32) | ((opts.msg_ix as u64) << 8) | (idx as u64);
    let session_ix = opts.session_ix;
    let msg_ix = opts.msg_ix;
    let anchor = opts.anchor.map(str::to_owned);
    let action_id = action.action_id.clone();

    row()
        .id(("rv-g-sub", key))
        .role(Role::Button)
        .aria_label(action.label.clone())
        .gap(px(5.0))
        .h(px(28.0))
        .px(px(10.0))
        .rounded(px(6.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_size(px(t.ui - 0.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .when(effective_disabled, |d| d.opacity(0.45))
        .when(!effective_disabled, |d| {
            d.cursor_pointer()
                .hover(|s| s.opacity(0.9))
                .when(opts.focused, |b| {
                    b.focusable()
                        .tab_stop(true)
                        .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
                })
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if let Some(a) = anchor.clone() {
                        this.submit_genui(
                            session_ix,
                            msg_ix,
                            a,
                            digest.clone(),
                            action_id.clone(),
                            cx,
                        );
                    }
                }))
        })
        .child(icon("Tick02Icon", 13.0, fg))
        .child(action.label.clone())
}

#[allow(clippy::too_many_arguments)]
fn render_genui_scope(
    genui: &GenUiCard,
    review: &Review,
    state: &State,
    draft: Option<&GenUiDraft>,
    scope: &[GenUiTabScope],
    depth: usize,
    pending: bool,
    narrow: bool,
    controls_interactive: bool,
    show_in_tab_actions: bool,
    action_disabled_base: bool,
    opts: &RenderOpts<'_>,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    if depth > 8 {
        return None;
    }
    let t = opts.t;
    let view_anchor = opts
        .anchor
        .map(str::to_owned)
        .unwrap_or_else(|| format!("msg:{}", opts.msg_ix));
    let mut section = col().w_full().min_w_0().gap(px(8.0));
    let mut has_any = false;

    if let Some(info_box) = genui::render_info_rows(genui, scope, pending, narrow, opts) {
        section = section.child(info_box);
        has_any = true;
    }
    if let Some(fields_box) = genui::render_fields(
        genui,
        &review.digest,
        draft,
        controls_interactive,
        scope,
        opts,
        cx,
    ) {
        section = section.child(fields_box);
        has_any = true;
    }
    if let Some(tables_box) = genui_table::render_tables(
        genui,
        &review.digest,
        state,
        draft,
        controls_interactive,
        scope,
        opts,
        cx,
    ) {
        section = section.child(tables_box);
        has_any = true;
    }
    if let Some(charts_box) = genui_chart::render_charts(
        genui,
        &review.digest,
        state,
        draft,
        controls_interactive,
        scope,
        opts,
        cx,
    ) {
        section = section.child(charts_box);
        has_any = true;
    }

    for (g_idx, group) in genui.tab_groups.iter().enumerate() {
        if group.tab_scope.as_slice() != scope || group.tabs.is_empty() {
            continue;
        }
        let active_id = active_tab_for(group, state, opts.session_ix, &view_anchor);
        let tab_base_key =
            ((opts.session_ix as u64) << 36) | ((opts.msg_ix as u64) << 18) | ((g_idx as u64) << 8);
        let session_ix = opts.session_ix;

        let mut tab_bar = row()
            .w_full()
            .min_w_0()
            .flex_wrap()
            .gap(px(3.0))
            .p(px(3.0))
            .rounded(px(7.0))
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(t.c("border-subtle"));

        for (t_idx, tab) in group.tabs.iter().enumerate() {
            let is_active = active_id == Some(tab.id.as_str());
            let click_view_anchor = view_anchor.clone();
            let click_group = group.id.clone();
            let click_tab = tab.id.clone();
            tab_bar = tab_bar.child(
                row()
                    .id(("rv-g-tab", tab_base_key + t_idx as u64))
                    .role(Role::Button)
                    .aria_label(tab.label.clone())
                    .h(px(26.0))
                    .px(px(10.0))
                    .rounded(px(5.0))
                    .items_center()
                    .cursor_pointer()
                    .bg(if is_active {
                        t.c("bg-raised")
                    } else {
                        t.c("bg-subtle")
                    })
                    .when(is_active, |d| {
                        d.border_1().border_color(t.c("border-default"))
                    })
                    .text_size(px(t.ui - 1.0))
                    .font_weight(if is_active {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if is_active {
                        t.c("text-primary")
                    } else {
                        t.c("text-secondary")
                    })
                    .when(!is_active, |d| {
                        d.hover(|s| s.text_color(t.c("text-primary")))
                    })
                    .when(opts.focused, |b| {
                        b.focusable()
                            .tab_stop(true)
                            .focus_visible(|s| s.border_1().border_color(t.c("focus-ring-color")))
                    })
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.select_genui_tab(
                            session_ix,
                            click_view_anchor.clone(),
                            click_group.clone(),
                            click_tab.clone(),
                            cx,
                        );
                    }))
                    .child(tab.label.clone()),
            );
        }

        let mut group_col = col().w_full().min_w_0().gap(px(8.0)).child(tab_bar);
        if let Some(active_tab_id) = active_id {
            let mut next_scope = scope.to_vec();
            next_scope.push(GenUiTabScope {
                group_id: group.id.clone(),
                tab_id: active_tab_id.to_owned(),
            });
            if let Some(panel) = render_genui_scope(
                genui,
                review,
                state,
                draft,
                &next_scope,
                depth + 1,
                pending,
                narrow,
                controls_interactive,
                show_in_tab_actions,
                action_disabled_base,
                opts,
                cx,
            ) {
                group_col = group_col.child(panel);
            }
        }
        section = section.child(group_col);
        has_any = true;
    }

    if !scope.is_empty() && show_in_tab_actions {
        let mut tab_bar_actions = row().w_full().flex_wrap().justify_end().gap(px(8.0));
        let mut any_btn = false;
        for (idx, sub_action) in genui.submit_actions.iter().enumerate() {
            if sub_action.tab_scope.as_slice() != scope {
                continue;
            }
            let action_disabled =
                action_disabled_base || is_submit_action_disabled(sub_action, genui, draft, cx);
            tab_bar_actions = tab_bar_actions.child(render_genui_submit_button(
                sub_action,
                review.digest.clone(),
                opts,
                action_disabled,
                idx,
                cx,
            ));
            any_btn = true;
        }
        if any_btn {
            section = section.child(tab_bar_actions);
            has_any = true;
        }
    }

    has_any.then_some(section)
}

pub(crate) fn render_card(
    title: &str,
    review: &Review,
    state: &State,
    opts: RenderOpts<'_>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = opts.t;
    let narrow = opts.width < 460.0;
    let pending = review.status == ReviewStatus::Pending;
    let (badge_text, badge_icon, badge_color_token) = status_badge(review.kind, review.status, t);
    let badge_color = t.c(badge_color_token);

    let anchor_str = opts.anchor;
    if review.kind == ReviewKind::ProblemReport
        && pending
        && opts.live_ready
        && state.needs_cloud_report_sync()
    {
        let view = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = view.update(cx, |this, cx| {
                this.sync_problem_report_cloud_status(cx);
            });
        });
    }
    let cloud_report_ready = state.cloud_report_ready();
    let report_dialog_open =
        anchor_str.is_some_and(|a| state.is_report_dialog_open(opts.session_ix, a));
    let in_flight =
        anchor_str.is_some_and(|a| state.is_in_flight(opts.session_ix, a, &review.digest));
    let card_error = anchor_str.and_then(|a| state.error_for(opts.session_ix, a, &review.digest));
    let awaiting = anchor_str.and_then(|a| state.awaiting_for(opts.session_ix, a, &review.digest));
    let selected_option = state.effective_selected_option(opts.session_ix, anchor_str, review);
    let note_draft = anchor_str.and_then(|a| state.note_for(opts.session_ix, a, &review.digest));
    let controls = anchor_str.and_then(|a| state.controls_for(opts.session_ix, a, &review.digest));
    let genui_draft =
        anchor_str.and_then(|a| state.genui_draft_for(opts.session_ix, a, &review.digest));
    let active_genui = anchor_str
        .and_then(|a| state.genui_preview_for(opts.session_ix, a, &review.digest))
        .or(review.genui.as_ref());
    let html_open_mode = active_genui.and_then(|g| {
        html::html_card_open_mode_for(
            review,
            g,
            html::supports_html_window_platform(),
            opts.live_ready,
            state.is_remote_workspace(),
            anchor_str.is_some(),
        )
    });
    let html_openable = html_open_mode.is_some();
    let html_view =
        anchor_str.and_then(|a| state.html_view_for(opts.session_ix, a, &review.digest));
    let other_html_busy =
        state.has_other_active_html_op(opts.session_ix, anchor_str, &review.digest);
    let preview_expanded = anchor_str.is_some_and(|a| state.preview_expanded(opts.session_ix, a));
    let options_expanded = anchor_str.map_or(pending, |a| {
        state.options_expanded(opts.session_ix, a, pending)
    });

    let border_color = if pending {
        match review.risk {
            ReviewRisk::High => t.c("danger").opacity(0.45),
            ReviewRisk::Caution => t.c("attention").opacity(0.42),
            _ => t.c("border-default"),
        }
    } else {
        t.c("border-subtle")
    };

    let bg_color = if pending {
        t.c("bg-surface")
    } else {
        t.c("bg-code-block")
    };

    let mut card = col()
        .w_full()
        .min_w_0()
        .rounded(px(10.0))
        .bg(bg_color)
        .border_1()
        .border_color(border_color)
        .px(px(14.0))
        .py(px(12.0))
        .gap(px(8.0))
        .when(pending, |d| {
            d.shadow(vec![
                BoxShadow::new(px(0.0), px(1.0), t.c("border-subtle")).blur_radius(px(4.0)),
            ])
        });

    // Header row: icon + kind chip + title + status badge
    let header = row()
        .w_full()
        .min_w_0()
        .gap(px(8.0))
        .items_center()
        .child(
            div()
                .flex_none()
                .size(px(22.0))
                .rounded(px(6.0))
                .bg(t.c("bg-subtle"))
                .flex()
                .items_center()
                .justify_center()
                .child(icon(
                    kind_icon(review.kind),
                    13.5,
                    if pending {
                        t.c("text-primary")
                    } else {
                        t.c("thread-muted")
                    },
                )),
        )
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(1.0))
                .child(
                    row()
                        .min_w_0()
                        .gap(px(6.0))
                        .items_center()
                        .child(
                            div()
                                .flex_none()
                                .px(px(6.0))
                                .py(px(1.0))
                                .rounded(px(4.0))
                                .bg(t.c("bg-subtle"))
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-secondary"))
                                .child(kind_label(review.kind, t)),
                        )
                        .when_some(review.version, |d, ver| {
                            d.child(
                                div()
                                    .flex_none()
                                    .px(px(5.0))
                                    .py(px(1.0))
                                    .rounded(px(4.0))
                                    .bg(t.c("bg-subtle"))
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("thread-muted"))
                                    .child(format!("v{ver}")),
                            )
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(t.ui))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("thread-ink"))
                                .child(title.to_owned()),
                        ),
                )
                .when_some(review.summary.as_ref().filter(|s| !s.is_empty()), |d, s| {
                    let display_summary = if html_openable && s.contains("(dismiss only)") {
                        t.tr(
                            "Waiting · HTML interactive card",
                            "等待应答 · HTML 交互卡片",
                        )
                        .to_owned()
                    } else {
                        s.clone()
                    };
                    d.child(
                        div()
                            .min_w_0()
                            .text_size(px(t.ui - 1.0))
                            .text_color(t.c("thread-muted"))
                            .child(display_summary),
                    )
                }),
        )
        .child(
            row()
                .flex_none()
                .gap(px(4.0))
                .px(px(7.0))
                .py(px(2.0))
                .rounded(px(999.0))
                .bg(t.c("bg-subtle"))
                .items_center()
                .child(icon(badge_icon, 12.0, badge_color))
                .child(
                    div()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(badge_color)
                        .child(badge_text),
                ),
        );
    card = card.child(header);

    // Warning banner (suppress contradictory legacy HTML-disabled copy when native window is available)
    if let Some(warning) = review
        .warning
        .as_ref()
        .filter(|w| !w.is_empty() && !(html_openable && w.contains("not executed in GPUI")))
    {
        let warn_color = if review.risk == ReviewRisk::High {
            t.c("danger")
        } else {
            t.c("attention")
        };
        card = card.child(
            row()
                .w_full()
                .min_w_0()
                .gap(px(6.0))
                .px(px(10.0))
                .py(px(7.0))
                .rounded(px(6.0))
                .bg(t.c("bg-subtle"))
                .border_l_2()
                .border_color(warn_color)
                .items_start()
                .child(
                    div()
                        .pt(px(1.5))
                        .child(icon("Shield01Icon", 13.5, warn_color)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(t.ui - 1.0))
                        .text_color(t.c("text-primary"))
                        .child(warning.clone()),
                ),
        );
    }

    // Structured impact rows
    if !review.rows.is_empty() {
        let mut rows_box = col()
            .w_full()
            .min_w_0()
            .rounded(px(7.0))
            .bg(if pending {
                t.c("bg-code-block")
            } else {
                t.c("bg-surface")
            })
            .border_1()
            .border_color(t.c("border-subtle"))
            .px(px(10.0))
            .py(px(8.0))
            .gap(px(6.0));

        for r in &review.rows {
            let value_el = if let Some(before) = r.before.as_ref() {
                row()
                    .min_w_0()
                    .flex_wrap()
                    .gap(px(5.0))
                    .items_center()
                    .child(
                        div()
                            .min_w_0()
                            .text_color(t.c("thread-muted"))
                            .child(before.clone()),
                    )
                    .child(div().text_color(t.c("thread-faint")).child("→"))
                    .child(
                        div()
                            .min_w_0()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(r.value.clone()),
                    )
            } else {
                let row_val = if html_openable
                    && r.label == "Mode"
                    && r.value.contains("not executed in GPUI")
                {
                    t.tr("HTML micro-app (offline)", "HTML 微应用（离线）")
                        .to_owned()
                } else {
                    r.value.clone()
                };
                row().min_w_0().child(
                    div()
                        .min_w_0()
                        .text_color(t.c("text-primary"))
                        .when(r.mono, |d| d.font_family(opts.code_family))
                        .child(row_val),
                )
            };

            let item_row = if narrow {
                col()
                    .w_full()
                    .min_w_0()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("thread-muted"))
                            .child(r.label.clone()),
                    )
                    .child(div().min_w_0().text_size(px(t.ui - 0.5)).child(value_el))
            } else {
                row()
                    .w_full()
                    .min_w_0()
                    .gap(px(10.0))
                    .items_start()
                    .child(
                        div()
                            .w(px(132.0))
                            .flex_none()
                            .text_size(px(t.ui - 1.0))
                            .text_color(t.c("thread-muted"))
                            .child(r.label.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(t.ui - 0.5))
                            .child(value_el),
                    )
            };

            rows_box = rows_box.child(item_row);
            if let Some(row_warn) = r.warning.as_ref() {
                rows_box = rows_box.child(
                    row()
                        .w_full()
                        .min_w_0()
                        .gap(px(5.0))
                        .pl(px(if narrow { 0.0 } else { 142.0 }))
                        .items_center()
                        .child(icon("Alert02Icon", 12.0, t.c("attention")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(t.ui - 1.5))
                                .text_color(t.c("attention"))
                                .child(row_warn.clone()),
                        ),
                );
            }
        }

        card = card.child(rows_box);
    }

    // Native interactive GenUI controls (spec mode only; HTML never executed)
    if let Some(genui) = active_genui {
        if let Some(sub) = genui.subtitle.as_ref().filter(|s| !s.is_empty()) {
            card = card.child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_size(px(t.ui - 0.5))
                    .text_color(t.c("text-secondary"))
                    .child(sub.clone()),
            );
        }
        let controls_interactive =
            matches!(review.status, ReviewStatus::Pending | ReviewStatus::Info)
                && (genui.can_save || !genui.submit_actions.is_empty())
                && genui.blocked_reasons.is_empty()
                && opts.live_ready
                && anchor_str.is_some()
                && opts.focused
                && !in_flight
                && awaiting.is_none();
        let dirty_badge = controls_interactive && genui_draft.is_some_and(|d| d.dirty);
        let hint_text = matches!(review.status, ReviewStatus::Pending | ReviewStatus::Info)
            .then(|| genui::interaction_hint(genui, html_openable, t))
            .flatten();
        if hint_text.is_some() || dirty_badge {
            card = card.child(
                row()
                    .w_full()
                    .min_w_0()
                    .justify_between()
                    .gap(px(8.0))
                    .items_center()
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(6.0))
                            .items_center()
                            .when_some(hint_text, |d, hint| {
                                d.text_size(px(t.ui - 1.5))
                                    .text_color(t.c("thread-muted"))
                                    .child(icon("InformationCircleIcon", 12.5, t.c("thread-muted")))
                                    .child(div().flex_1().min_w_0().child(hint))
                            }),
                    )
                    .when(dirty_badge, |d| {
                        let reset_key = ((opts.session_ix as u64) << 32) | (opts.msg_ix as u64);
                        let reset_anchor = anchor_str.map(str::to_owned);
                        let session_ix = opts.session_ix;
                        let reset_label = t.tr("Reset", "重置");
                        d.child(
                            row()
                                .flex_none()
                                .gap(px(6.0))
                                .items_center()
                                .child(
                                    div()
                                        .flex_none()
                                        .px(px(6.0))
                                        .py(px(1.0))
                                        .rounded(px(4.0))
                                        .bg(t.c("control-on-tint"))
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("control-on"))
                                        .child(t.tr("Unsaved edits", "有未保存修改")),
                                )
                                .when_some(reset_anchor, |r, a| {
                                    r.child(
                                        row()
                                            .id(("rv-g-reset", reset_key))
                                            .role(Role::Button)
                                            .aria_label(reset_label)
                                            .gap(px(3.0))
                                            .px(px(6.0))
                                            .py(px(1.5))
                                            .rounded(px(4.0))
                                            .bg(t.c("bg-subtle"))
                                            .border_1()
                                            .border_color(t.c("border-default"))
                                            .cursor_pointer()
                                            .text_size(px(10.5))
                                            .text_color(t.c("text-secondary"))
                                            .hover(|s| s.text_color(t.c("text-primary")))
                                            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                                window.prevent_default();
                                                cx.stop_propagation();
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.reset_genui_draft(session_ix, &a, cx);
                                            }))
                                            .child(icon("RefreshIcon", 11.0, t.c("text-secondary")))
                                            .child(reset_label),
                                    )
                                }),
                        )
                    }),
            );
        }
        let show_in_tab_actions = genui.blocked_reasons.is_empty()
            && review
                .actions
                .iter()
                .any(|a| a.id == ReviewDecision::Submit)
            && !in_flight
            && awaiting.is_none();
        let action_disabled_base = !opts.live_ready || anchor_str.is_none() || !opts.focused;
        if let Some(body) = render_genui_scope(
            genui,
            review,
            state,
            genui_draft,
            &[],
            0,
            pending,
            narrow,
            controls_interactive,
            show_in_tab_actions,
            action_disabled_base,
            &opts,
            cx,
        ) {
            card = card.child(body);
        }
    }

    // Structured card-specific interactive controls (SSH, Bot target, Channel reply, Marketplace)
    let card_controls_interactive = pending
        && opts.live_ready
        && anchor_str.is_some()
        && opts.focused
        && !in_flight
        && awaiting.is_none();

    if let Some(cfg) = review.ssh_access.as_ref()
        && card_controls_interactive
        && let Some(anchor) = anchor_str.map(str::to_owned)
    {
        let selected_dur = controls
            .and_then(|c| c.ssh_duration)
            .unwrap_or(cfg.default_duration);
        let session_ix = opts.session_ix;
        let base_key = ((opts.session_ix as u64) << 32) | ((opts.msg_ix as u64) << 8);
        let mut dur_bar = row()
            .w_full()
            .min_w_0()
            .flex_wrap()
            .gap(px(6.0))
            .items_center();
        dur_bar = dur_bar.child(
            div()
                .text_size(px(t.ui - 1.0))
                .text_color(t.c("thread-muted"))
                .child(format!(
                    "{} ({})",
                    t.tr("Lease duration", "租约时长"),
                    cfg.requested_level
                )),
        );
        for (i, minutes) in [15u16, 30, 0].into_iter().enumerate() {
            let active = selected_dur == minutes;
            let text = match minutes {
                15 => t.tr("15 min", "15 分钟"),
                30 => t.tr("30 min", "30 分钟"),
                _ => t.tr("This session", "整个会话"),
            };
            let a = anchor.clone();
            let d = review.digest.clone();
            dur_bar = dur_bar.child(
                row()
                    .id(("rv-ssh-dur", base_key | (i as u64)))
                    .role(Role::Button)
                    .aria_label(text)
                    .h(px(24.0))
                    .px(px(8.0))
                    .rounded(px(5.0))
                    .bg(if active {
                        t.c("control-on-tint")
                    } else {
                        t.c("bg-subtle")
                    })
                    .border_1()
                    .border_color(if active {
                        t.c("control-on")
                    } else {
                        t.c("border-default")
                    })
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .text_color(if active {
                        t.c("control-on")
                    } else {
                        t.c("text-primary")
                    })
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.set_review_ssh_duration(session_ix, a.clone(), d.clone(), minutes, cx);
                    }))
                    .child(text),
            );
        }
        if cfg.allow_read_only {
            dur_bar = dur_bar.child(
                div()
                    .text_size(px(11.0))
                    .text_color(t.c("thread-muted"))
                    .child(t.tr("or allow read-only below", "或下方降级为只读")),
            );
        }
        card = card.child(dur_bar);
    }

    if let Some(cfg) = review.ssh_exec.as_ref()
        && card_controls_interactive
        && cfg.phase == "pending_exec"
        && cfg.can_canary
        && let Some(anchor) = anchor_str.map(str::to_owned)
    {
        let canary_on = controls
            .and_then(|c| c.ssh_canary)
            .unwrap_or(cfg.default_canary);
        let chosen_alias = controls
            .and_then(|c| c.ssh_canary_alias.as_deref())
            .filter(|s| !s.is_empty())
            .unwrap_or(&cfg.canary_alias);
        let session_ix = opts.session_ix;
        let base_key = ((opts.session_ix as u64) << 32) | ((opts.msg_ix as u64) << 8);
        let toggle_anchor = anchor.clone();
        let toggle_digest = review.digest.clone();
        let toggle_label = t.tr("Run on 1 canary host first", "先在单台主机灰度验证");
        let mut ssh_box = col()
            .w_full()
            .min_w_0()
            .gap(px(6.0))
            .px(px(10.0))
            .py(px(8.0))
            .rounded(px(7.0))
            .bg(t.c("bg-subtle"))
            .child(
                row()
                    .id(("rv-ssh-canary", base_key))
                    .role(Role::Button)
                    .aria_label(toggle_label)
                    .gap(px(6.0))
                    .items_center()
                    .cursor_pointer()
                    .text_size(px(t.ui - 0.5))
                    .text_color(t.c("text-primary"))
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.set_review_ssh_canary(
                            session_ix,
                            toggle_anchor.clone(),
                            toggle_digest.clone(),
                            !canary_on,
                            cx,
                        );
                    }))
                    .child(icon(
                        if canary_on {
                            "CheckmarkSquare02Icon"
                        } else {
                            "SquareIcon"
                        },
                        14.0,
                        if canary_on {
                            t.c("control-on")
                        } else {
                            t.c("thread-muted")
                        },
                    ))
                    .child(toggle_label),
            );
        if canary_on && !cfg.target_aliases.is_empty() {
            let mut host_row = row()
                .w_full()
                .min_w_0()
                .flex_wrap()
                .gap(px(5.0))
                .items_center();
            host_row = host_row.child(
                div()
                    .text_size(px(11.0))
                    .text_color(t.c("thread-muted"))
                    .child(t.tr("Canary host:", "灰度主机：")),
            );
            for (i, alias) in cfg.target_aliases.iter().enumerate() {
                let active = chosen_alias == alias.as_str();
                let a = anchor.clone();
                let d = review.digest.clone();
                let al = alias.clone();
                host_row = host_row.child(
                    row()
                        .id(("rv-ssh-calias", base_key | (i as u64)))
                        .role(Role::Button)
                        .aria_label(alias.clone())
                        .h(px(22.0))
                        .px(px(7.0))
                        .rounded(px(5.0))
                        .bg(if active {
                            t.c("control-on-tint")
                        } else {
                            t.c("bg-surface")
                        })
                        .border_1()
                        .border_color(if active {
                            t.c("control-on")
                        } else {
                            t.c("border-default")
                        })
                        .cursor_pointer()
                        .font_family(opts.code_family)
                        .text_size(px(11.0))
                        .text_color(if active {
                            t.c("control-on")
                        } else {
                            t.c("text-primary")
                        })
                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.set_review_ssh_canary_alias(
                                session_ix,
                                a.clone(),
                                d.clone(),
                                al.clone(),
                                cx,
                            );
                        }))
                        .child(alias.clone()),
                );
            }
            ssh_box = ssh_box.child(host_row);
        }
        card = card.child(ssh_box);
    }

    if let Some(cfg) = review.ssh_exec.as_ref()
        && cfg.phase == "pending_rollout"
        && cfg.canary_failed
    {
        card = card.child(
            row()
                .w_full()
                .min_w_0()
                .gap(px(6.0))
                .px(px(9.0))
                .py(px(6.0))
                .rounded(px(6.0))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("danger").opacity(0.45))
                .items_center()
                .child(icon("Alert02Icon", 13.0, t.c("danger")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(t.ui - 1.0))
                        .text_color(t.c("danger"))
                        .child(t.tr(
                            "Canary failed. Stopping rollout is recommended.",
                            "灰度主机执行失败，建议停止继续发布。",
                        )),
                ),
        );
    }

    let mut bot_target_needs_selection = false;
    if let Some(cfg) = review.bot_target.as_ref()
        && card_controls_interactive
        && !cfg.handoff
        && (cfg.can_lower_to_read || cfg.can_all_projects || !cfg.projects.is_empty())
        && let Some(anchor) = anchor_str.map(str::to_owned)
    {
        let session_ix = opts.session_ix;
        let base_key = ((opts.session_ix as u64) << 32) | ((opts.msg_ix as u64) << 8);
        let default_indices: Vec<usize> = cfg
            .projects
            .iter()
            .filter(|p| p.selected)
            .map(|p| p.index)
            .collect();
        let all_projects =
            cfg.can_all_projects && controls.and_then(|c| c.bot_all_projects).unwrap_or(false);
        let selected_indices: Vec<usize> = controls
            .and_then(|c| c.bot_project_indices.clone())
            .unwrap_or_else(|| default_indices.clone());
        let chosen_level = controls
            .and_then(|c| c.bot_level.as_deref())
            .unwrap_or(&cfg.requested_level);
        if !cfg.has_requested_project && !all_projects && selected_indices.is_empty() {
            bot_target_needs_selection = true;
        }

        let mut bot_box = col()
            .w_full()
            .min_w_0()
            .gap(px(6.0))
            .px(px(10.0))
            .py(px(8.0))
            .rounded(px(7.0))
            .bg(t.c("bg-subtle"));

        if cfg.is_folder_migration {
            let existing = cfg.existing_folder_level.as_deref().unwrap_or("read");
            let target = cfg.migration_target_level.as_deref().unwrap_or("read");
            let existing_word = if existing == "read" {
                t.tr("read-only", "仅只读")
            } else {
                t.tr("read & write", "读写")
            };
            let target_word = if target == "read" {
                t.tr("read-only", "仅只读")
            } else {
                t.tr("read & write", "读写")
            };
            let note = if cfg.migration_raises_level {
                if t.zh {
                    format!(
                        "该路径已有“{existing_word}”文件夹持久授权；迁移为项目授权将提升为“{target_word}”。"
                    )
                } else {
                    format!(
                        "This path already has a permanent {existing_word} folder grant; migrating to a project grant raises it to {target_word}."
                    )
                }
            } else if t.zh {
                format!("该路径已有“{existing_word}”文件夹持久授权，可一键迁移为项目授权。")
            } else {
                format!(
                    "This path already has a permanent {existing_word} folder grant and can be migrated to a project grant."
                )
            };
            bot_box = bot_box.child(
                div()
                    .text_size(px(11.0))
                    .text_color(t.c("text-secondary"))
                    .child(note),
            );
        }

        if cfg.can_lower_to_read && !cfg.register_only && !cfg.unregister_only {
            let mut lvl_row = row()
                .w_full()
                .min_w_0()
                .flex_wrap()
                .gap(px(6.0))
                .items_center();
            lvl_row = lvl_row.child(
                div()
                    .text_size(px(11.0))
                    .text_color(t.c("thread-muted"))
                    .child(t.tr("Permission level:", "授权级别：")),
            );
            let choices = ["read", cfg.requested_level.as_str()];
            for (i, lvl) in choices.into_iter().enumerate() {
                let active = chosen_level == lvl;
                let label = if lvl == "read" {
                    t.tr("Read only", "仅只读")
                } else {
                    t.tr("Read & write", "读写")
                };
                let a = anchor.clone();
                let d = review.digest.clone();
                let lv = lvl.to_owned();
                lvl_row = lvl_row.child(
                    row()
                        .id(("rv-bot-lvl", base_key | (i as u64)))
                        .role(Role::Button)
                        .aria_label(label.to_owned())
                        .h(px(23.0))
                        .px(px(8.0))
                        .rounded(px(5.0))
                        .bg(if active {
                            t.c("control-on-tint")
                        } else {
                            t.c("bg-surface")
                        })
                        .border_1()
                        .border_color(if active {
                            t.c("control-on")
                        } else {
                            t.c("border-default")
                        })
                        .cursor_pointer()
                        .text_size(px(11.0))
                        .text_color(if active {
                            t.c("control-on")
                        } else {
                            t.c("text-primary")
                        })
                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.set_review_bot_level(
                                session_ix,
                                a.clone(),
                                d.clone(),
                                lv.clone(),
                                cx,
                            );
                        }))
                        .child(label.to_owned()),
                );
            }
            bot_box = bot_box.child(lvl_row);
        }

        if cfg.can_all_projects {
            let mut scope_row = row()
                .w_full()
                .min_w_0()
                .flex_wrap()
                .gap(px(6.0))
                .items_center();
            scope_row = scope_row.child(
                div()
                    .text_size(px(11.0))
                    .text_color(t.c("thread-muted"))
                    .child(t.tr("Scope:", "授权范围：")),
            );
            for (i, (is_all, label)) in [
                (false, t.tr("Selected projects", "仅所选项目")),
                (true, t.tr("All projects on host", "此电脑全部项目")),
            ]
            .into_iter()
            .enumerate()
            {
                let active = all_projects == is_all;
                let a = anchor.clone();
                let d = review.digest.clone();
                scope_row = scope_row.child(
                    row()
                        .id(("rv-bot-scope", base_key | (i as u64)))
                        .role(Role::Button)
                        .aria_label(label)
                        .h(px(23.0))
                        .px(px(8.0))
                        .rounded(px(5.0))
                        .bg(if active {
                            t.c("control-on-tint")
                        } else {
                            t.c("bg-surface")
                        })
                        .border_1()
                        .border_color(if active {
                            t.c("control-on")
                        } else {
                            t.c("border-default")
                        })
                        .cursor_pointer()
                        .text_size(px(11.0))
                        .text_color(if active {
                            t.c("control-on")
                        } else {
                            t.c("text-primary")
                        })
                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.set_review_bot_all_projects(
                                session_ix,
                                a.clone(),
                                d.clone(),
                                is_all,
                                cx,
                            );
                        }))
                        .child(label),
                );
            }
            bot_box = bot_box.child(scope_row);
        }

        if !cfg.has_requested_project && !all_projects && !cfg.projects.is_empty() {
            let mut proj_row = row()
                .w_full()
                .min_w_0()
                .flex_wrap()
                .gap(px(5.0))
                .items_center();
            for proj in &cfg.projects {
                let locked_existing = proj.existing && !cfg.unregister_only;
                let checked = locked_existing || selected_indices.contains(&proj.index);
                let a = anchor.clone();
                let d = review.digest.clone();
                let def = default_indices.clone();
                let idx = proj.index;
                let label = if proj.existing {
                    if t.zh {
                        format!("{}（已授权）", proj.name)
                    } else {
                        format!("{} (granted)", proj.name)
                    }
                } else {
                    proj.name.clone()
                };
                proj_row = proj_row.child(
                    row()
                        .id(("rv-bot-proj", base_key | (idx as u64)))
                        .role(Role::Button)
                        .aria_label(label.clone())
                        .gap(px(4.0))
                        .h(px(24.0))
                        .px(px(8.0))
                        .rounded(px(5.0))
                        .bg(if checked {
                            t.c("control-on-tint")
                        } else {
                            t.c("bg-surface")
                        })
                        .border_1()
                        .border_color(if checked {
                            t.c("control-on")
                        } else {
                            t.c("border-default")
                        })
                        .when(locked_existing, |d| d.opacity(0.6))
                        .when(!locked_existing, |button| {
                            button
                                .cursor_pointer()
                                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.toggle_review_bot_project(
                                        session_ix,
                                        a.clone(),
                                        d.clone(),
                                        idx,
                                        def.clone(),
                                        cx,
                                    );
                                }))
                        })
                        .text_size(px(11.5))
                        .text_color(if checked {
                            t.c("control-on")
                        } else {
                            t.c("text-primary")
                        })
                        .child(icon(
                            if checked {
                                "CheckmarkSquare02Icon"
                            } else {
                                "SquareIcon"
                            },
                            12.5,
                            if checked {
                                t.c("control-on")
                            } else {
                                t.c("thread-muted")
                            },
                        ))
                        .child(label),
                );
            }
            bot_box = bot_box.child(proj_row);
        }

        if bot_target_needs_selection {
            bot_box = bot_box.child(
                div()
                    .text_size(px(11.0))
                    .text_color(t.c("attention"))
                    .child(t.tr(
                        "Select at least one project or choose All projects before approving.",
                        "请先至少选择一个项目，或切换为全部项目后再授权。",
                    )),
            );
        }
        card = card.child(bot_box);
    }

    if let Some(cfg) = review.bot_channel_reply.as_ref()
        && cfg.editable
        && card_controls_interactive
        && let Some(anchor) = anchor_str.map(str::to_owned)
    {
        let session_ix = opts.session_ix;
        let key = ((opts.session_ix as u64) << 32) | (opts.msg_ix as u64);
        if let Some(input) = controls.and_then(|c| c.channel_text.as_ref()) {
            let label = t.tr("Reply text", "回复内容");
            card = card.child(
                col()
                    .w_full()
                    .min_w_0()
                    .gap(px(5.0))
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(7.0))
                    .bg(t.c("bg-subtle"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(t.c("thread-muted"))
                            .child(if t.zh {
                                format!("编辑回复文本（最多 {} 字符）", cfg.max_chars)
                            } else {
                                format!("Edit reply text (up to {} chars)", cfg.max_chars)
                            }),
                    )
                    .child(note_editor(input, label, opts.focused, t)),
            );
        } else {
            let edit_label = t.tr("Edit reply text", "编辑回复内容");
            let initial = cfg.initial_text.clone();
            let d = review.digest.clone();
            card = card.child(
                row().w_full().justify_start().child(
                    row()
                        .id(("rv-chan-edit", key))
                        .role(Role::Button)
                        .aria_label(edit_label)
                        .gap(px(4.0))
                        .h(px(24.0))
                        .px(px(8.0))
                        .rounded(px(5.0))
                        .bg(t.c("bg-subtle"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .cursor_pointer()
                        .text_size(px(11.5))
                        .text_color(t.c("control-on"))
                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.open_review_channel_editor(
                                session_ix,
                                anchor.clone(),
                                d.clone(),
                                initial.clone(),
                                window,
                                cx,
                            );
                        }))
                        .child(edit_label),
                ),
            );
        }
    }

    if let Some(cfg) = review.market_publish.as_ref()
        && card_controls_interactive
        && let Some(anchor) = anchor_str.map(str::to_owned)
    {
        let session_ix = opts.session_ix;
        let base_key = ((opts.session_ix as u64) << 32) | ((opts.msg_ix as u64) << 8);
        let mut pub_box = col()
            .w_full()
            .min_w_0()
            .gap(px(6.0))
            .px(px(10.0))
            .py(px(8.0))
            .rounded(px(7.0))
            .bg(t.c("bg-subtle"));
        let mut has_pub_ui = false;

        if cfg.can_choose_visibility {
            has_pub_ui = true;
            let chosen_vis = controls
                .and_then(|c| c.market_visibility.as_deref())
                .unwrap_or(&cfg.default_visibility);
            let mut vis_row = row()
                .w_full()
                .min_w_0()
                .flex_wrap()
                .gap(px(5.0))
                .items_center();
            vis_row = vis_row.child(
                div()
                    .text_size(px(11.0))
                    .text_color(t.c("thread-muted"))
                    .child(format!(
                        "{} ({}):",
                        t.tr("Visibility", "可见性"),
                        cfg.action
                    )),
            );
            for (i, (vis, label)) in [
                ("public", t.tr("Public", "公开")),
                ("link", t.tr("Unlisted link", "仅链接可见")),
                ("private", t.tr("Private", "私有")),
            ]
            .into_iter()
            .enumerate()
            {
                let active = chosen_vis == vis;
                let a = anchor.clone();
                let d = review.digest.clone();
                let v = vis.to_owned();
                vis_row = vis_row.child(
                    row()
                        .id(("rv-mkt-vis", base_key | (i as u64)))
                        .role(Role::Button)
                        .aria_label(label)
                        .h(px(23.0))
                        .px(px(8.0))
                        .rounded(px(5.0))
                        .bg(if active {
                            t.c("control-on-tint")
                        } else {
                            t.c("bg-surface")
                        })
                        .border_1()
                        .border_color(if active {
                            t.c("control-on")
                        } else {
                            t.c("border-default")
                        })
                        .cursor_pointer()
                        .text_size(px(11.0))
                        .text_color(if active {
                            t.c("control-on")
                        } else {
                            t.c("text-primary")
                        })
                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.set_review_market_visibility(
                                session_ix,
                                a.clone(),
                                d.clone(),
                                v.clone(),
                                cx,
                            );
                        }))
                        .child(label),
                );
            }
            pub_box = pub_box.child(vis_row);
        }

        if let Some(notes_input) = controls.and_then(|c| c.market_notes.as_ref()) {
            has_pub_ui = true;
            let notes_label = t.tr("Version notes", "版本说明");
            pub_box = pub_box
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(t.c("thread-muted"))
                        .child(if t.zh {
                            format!("版本说明（最多 {} 字符）", cfg.max_notes_chars)
                        } else {
                            format!("Version notes (up to {} chars)", cfg.max_notes_chars)
                        }),
                )
                .child(note_editor(notes_input, notes_label, opts.focused, t));
            if let Some(handle_input) = controls.and_then(|c| c.market_handle.as_ref()) {
                let handle_label = t.tr("Publisher handle", "发布者标识");
                pub_box = pub_box
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(t.c("thread-muted"))
                            .child(handle_label),
                    )
                    .child(note_editor(handle_input, handle_label, opts.focused, t));
            }
        } else if cfg.action == "publish" {
            has_pub_ui = true;
            let btn_label = if cfg.suggested_handle.is_some() {
                t.tr("Edit notes & publisher handle", "编辑版本说明与发布者标识")
            } else {
                t.tr("Edit version notes", "编辑版本说明")
            };
            let a = anchor.clone();
            let d = review.digest.clone();
            let init_notes = cfg.initial_notes.clone();
            let init_handle = cfg.suggested_handle.clone();
            pub_box = pub_box.child(
                row().w_full().justify_start().child(
                    row()
                        .id(("rv-mkt-edit", base_key))
                        .role(Role::Button)
                        .aria_label(btn_label)
                        .h(px(23.0))
                        .px(px(8.0))
                        .rounded(px(5.0))
                        .bg(t.c("bg-surface"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .cursor_pointer()
                        .text_size(px(11.0))
                        .text_color(t.c("control-on"))
                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.open_review_market_editor(
                                CardTarget {
                                    session_ix,
                                    anchor: a.clone(),
                                    digest: d.clone(),
                                },
                                init_notes.clone(),
                                init_handle.clone(),
                                window,
                                cx,
                            );
                        }))
                        .child(btn_label),
                ),
            );
        }

        if has_pub_ui {
            card = card.child(pub_box);
        }
    }

    // macOS File Access quick OS actions (Open System Settings / Reopen Kettu)
    if let Some(cfg) = review.file_access.as_ref()
        && card_controls_interactive
        && (cfg.can_open_settings || cfg.can_reopen || !cfg.is_mac_os)
        && let Some(anchor) = anchor_str.map(str::to_owned)
    {
        let session_ix = opts.session_ix;
        let base_key = ((opts.session_ix as u64) << 32) | ((opts.msg_ix as u64) << 8);
        let mut fa_bar = row()
            .w_full()
            .min_w_0()
            .flex_wrap()
            .gap(px(6.0))
            .items_center();
        if cfg.can_open_settings {
            let a = anchor.clone();
            let d = review.digest.clone();
            let lbl = t.tr("Open System Settings", "打开系统设置");
            fa_bar = fa_bar.child(
                row()
                    .id(("rv-fa-settings", base_key))
                    .role(Role::Button)
                    .aria_label(lbl)
                    .gap(px(4.0))
                    .h(px(24.0))
                    .px(px(8.0))
                    .rounded(px(5.0))
                    .bg(t.c("bg-subtle"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .text_color(t.c("control-on"))
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.run_file_access_op(
                            session_ix,
                            a.clone(),
                            d.clone(),
                            "openSettings",
                            cx,
                        );
                    }))
                    .child(icon("ArrowUpRight01Icon", 12.0, t.c("control-on")))
                    .child(lbl),
            );
        }
        if cfg.can_reopen {
            let a = anchor.clone();
            let d = review.digest.clone();
            let lbl = t.tr("Reopen Kettu", "重新打开 Kettu");
            fa_bar = fa_bar.child(
                row()
                    .id(("rv-fa-reopen", base_key | 1))
                    .role(Role::Button)
                    .aria_label(lbl)
                    .gap(px(4.0))
                    .h(px(24.0))
                    .px(px(8.0))
                    .rounded(px(5.0))
                    .bg(t.c("bg-subtle"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .text_color(t.c("text-primary"))
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.run_file_access_op(session_ix, a.clone(), d.clone(), "reopen", cx);
                    }))
                    .child(icon("RefreshIcon", 12.0, t.c("text-secondary")))
                    .child(lbl),
            );
        }
        if !cfg.is_mac_os {
            fa_bar = fa_bar.child(
                div()
                    .text_size(px(11.0))
                    .text_color(t.c("thread-muted"))
                    .child(t.tr(
                        "System Settings & Reopen apply on macOS only.",
                        "系统设置与重新打开仅适用于 macOS。",
                    )),
            );
        }
        card = card.child(fa_bar);
    }

    // Escalated Bot work request: nested questions
    if !review.work_questions.is_empty()
        && card_controls_interactive
        && let Some(anchor) = anchor_str.map(str::to_owned)
    {
        let session_ix = opts.session_ix;
        let base_key = ((opts.session_ix as u64) << 32) | ((opts.msg_ix as u64) << 12);
        let mut q_box = col()
            .w_full()
            .min_w_0()
            .gap(px(8.0))
            .px(px(10.0))
            .py(px(8.0))
            .rounded(px(7.0))
            .bg(t.c("bg-subtle"));

        for (q_idx, q) in review.work_questions.iter().enumerate() {
            let draft = controls.and_then(|c| c.work_answers.get(&q_idx));
            let picked = draft.map(|d| d.choices.as_slice()).unwrap_or(&[]);
            let mut item = col().w_full().min_w_0().gap(px(5.0)).child(
                row()
                    .w_full()
                    .min_w_0()
                    .gap(px(6.0))
                    .items_center()
                    .child(
                        div()
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .bg(t.c("bg-surface"))
                            .text_size(px(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-secondary"))
                            .child(q.header.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(t.ui - 0.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(q.question.clone()),
                    ),
            );
            if !q.options.is_empty() {
                let mut opts_row = row()
                    .w_full()
                    .min_w_0()
                    .flex_wrap()
                    .gap(px(5.0))
                    .items_center();
                for (c_idx, opt) in q.options.iter().enumerate() {
                    let active = picked.contains(&c_idx);
                    let a = anchor.clone();
                    let d = review.digest.clone();
                    let multi = q.multi_select;
                    let aria = match opt.description.as_deref() {
                        Some(desc) if !desc.is_empty() => format!("{} — {desc}", opt.label),
                        _ => opt.label.clone(),
                    };
                    opts_row = opts_row.child(
                        row()
                            .id((
                                "rv-wq-opt",
                                base_key | ((q_idx as u64) << 6) | (c_idx as u64),
                            ))
                            .role(Role::Button)
                            .aria_label(aria)
                            .gap(px(4.0))
                            .h(px(24.0))
                            .px(px(8.0))
                            .rounded(px(5.0))
                            .bg(if active {
                                t.c("control-on-tint")
                            } else {
                                t.c("bg-surface")
                            })
                            .border_1()
                            .border_color(if active {
                                t.c("control-on")
                            } else {
                                t.c("border-default")
                            })
                            .cursor_pointer()
                            .text_size(px(11.5))
                            .text_color(if active {
                                t.c("control-on")
                            } else {
                                t.c("text-primary")
                            })
                            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                window.prevent_default();
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle_work_question_choice(
                                    CardTarget {
                                        session_ix,
                                        anchor: a.clone(),
                                        digest: d.clone(),
                                    },
                                    q_idx,
                                    c_idx,
                                    multi,
                                    cx,
                                );
                            }))
                            .child(opt.label.clone()),
                    );
                }
                item = item.child(opts_row);
            }
            if q.allows_text {
                if let Some(input) = draft.and_then(|d| d.text.as_ref()) {
                    let lbl = t.tr("Custom answer", "自定义回答");
                    item = item.child(note_editor(input, lbl, opts.focused, t));
                } else {
                    let a = anchor.clone();
                    let d = review.digest.clone();
                    let secret = q.secret;
                    let lbl = if secret {
                        t.tr("Enter secret answer…", "输入敏感回答…")
                    } else {
                        t.tr("Write custom answer…", "填写自定义回答…")
                    };
                    item = item.child(
                        row().w_full().justify_start().child(
                            row()
                                .id(("rv-wq-txt", base_key | (q_idx as u64)))
                                .role(Role::Button)
                                .aria_label(lbl)
                                .h(px(23.0))
                                .px(px(8.0))
                                .rounded(px(5.0))
                                .bg(t.c("bg-surface"))
                                .border_1()
                                .border_color(t.c("border-default"))
                                .cursor_pointer()
                                .text_size(px(11.0))
                                .text_color(t.c("control-on"))
                                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.open_work_question_text(
                                        CardTarget {
                                            session_ix,
                                            anchor: a.clone(),
                                            digest: d.clone(),
                                        },
                                        q_idx,
                                        secret,
                                        window,
                                        cx,
                                    );
                                }))
                                .child(lbl),
                        ),
                    );
                }
            }
            q_box = q_box.child(item);
        }
        card = card.child(q_box);
    }

    // Escalated Bot work request: MCP elicitation (form or URL authorization)
    if let Some(elic) = review.work_elicitation.as_ref()
        && card_controls_interactive
        && let Some(anchor) = anchor_str.map(str::to_owned)
    {
        let session_ix = opts.session_ix;
        let base_key = ((opts.session_ix as u64) << 32) | ((opts.msg_ix as u64) << 12);
        if elic.kind == "form" {
            let mut f_box = col()
                .w_full()
                .min_w_0()
                .gap(px(8.0))
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(7.0))
                .bg(t.c("bg-subtle"))
                .child(
                    div()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-secondary"))
                        .child(if elic.message.is_empty() {
                            elic.server.clone()
                        } else {
                            format!("{} · {}", elic.server, elic.message)
                        }),
                );

            for (f_idx, field) in elic.fields.iter().enumerate() {
                let title_text = if field.required {
                    format!("{} *", field.title)
                } else {
                    field.title.clone()
                };
                let mut f_col = col().w_full().min_w_0().gap(px(4.0)).child(
                    div()
                        .text_size(px(t.ui - 1.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(title_text),
                );
                if let Some(desc) = field.description.as_deref().filter(|s| !s.is_empty()) {
                    f_col = f_col.child(
                        div()
                            .text_size(px(11.0))
                            .text_color(t.c("thread-muted"))
                            .child(desc.to_owned()),
                    );
                }
                match field.field_type.as_str() {
                    "boolean" => {
                        let def = field.default_bool.unwrap_or(false);
                        let val = controls
                            .and_then(|c| c.work_form_bool.get(&field.key).copied())
                            .unwrap_or(def);
                        let a = anchor.clone();
                        let d = review.digest.clone();
                        let k = field.key.clone();
                        let lbl = if val {
                            t.tr("Yes (true)", "是（true）")
                        } else {
                            t.tr("No (false)", "否（false）")
                        };
                        f_col = f_col.child(
                            row()
                                .id(("rv-wf-bool", base_key | (f_idx as u64)))
                                .role(Role::Button)
                                .aria_label(lbl)
                                .gap(px(5.0))
                                .h(px(24.0))
                                .px(px(8.0))
                                .rounded(px(5.0))
                                .bg(if val {
                                    t.c("control-on-tint")
                                } else {
                                    t.c("bg-surface")
                                })
                                .border_1()
                                .border_color(if val {
                                    t.c("control-on")
                                } else {
                                    t.c("border-default")
                                })
                                .cursor_pointer()
                                .text_size(px(11.5))
                                .text_color(if val {
                                    t.c("control-on")
                                } else {
                                    t.c("text-primary")
                                })
                                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.toggle_work_form_bool(
                                        session_ix,
                                        a.clone(),
                                        d.clone(),
                                        k.clone(),
                                        def,
                                        cx,
                                    );
                                }))
                                .child(lbl),
                        );
                    }
                    "choice" | "choices" => {
                        let multi = field.field_type == "choices";
                        let defaults: Vec<String> = if multi {
                            field.default_choices.clone()
                        } else {
                            field.default_text.clone().into_iter().collect()
                        };
                        let current = controls
                            .and_then(|c| c.work_form_choices.get(&field.key).cloned())
                            .unwrap_or_else(|| defaults.clone());
                        let mut c_row = row()
                            .w_full()
                            .min_w_0()
                            .flex_wrap()
                            .gap(px(5.0))
                            .items_center();
                        for (c_idx, ch) in field.choices.iter().enumerate() {
                            let active = current.iter().any(|v| v == &ch.value);
                            let a = anchor.clone();
                            let d = review.digest.clone();
                            let k = field.key.clone();
                            let v = ch.value.clone();
                            let defs = defaults.clone();
                            c_row = c_row.child(
                                row()
                                    .id((
                                        "rv-wf-ch",
                                        base_key | ((f_idx as u64) << 6) | (c_idx as u64),
                                    ))
                                    .role(Role::Button)
                                    .aria_label(ch.label.clone())
                                    .h(px(23.0))
                                    .px(px(8.0))
                                    .rounded(px(5.0))
                                    .bg(if active {
                                        t.c("control-on-tint")
                                    } else {
                                        t.c("bg-surface")
                                    })
                                    .border_1()
                                    .border_color(if active {
                                        t.c("control-on")
                                    } else {
                                        t.c("border-default")
                                    })
                                    .cursor_pointer()
                                    .text_size(px(11.0))
                                    .text_color(if active {
                                        t.c("control-on")
                                    } else {
                                        t.c("text-primary")
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                        window.prevent_default();
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.toggle_work_form_choice(
                                            CardTarget {
                                                session_ix,
                                                anchor: a.clone(),
                                                digest: d.clone(),
                                            },
                                            WorkFormChoiceEdit {
                                                key: k.clone(),
                                                value: v.clone(),
                                                multi,
                                                defaults: defs.clone(),
                                            },
                                            cx,
                                        );
                                    }))
                                    .child(ch.label.clone()),
                            );
                        }
                        f_col = f_col.child(c_row);
                    }
                    _ => {
                        if let Some(input) = controls.and_then(|c| c.work_form_text.get(&field.key))
                        {
                            let lbl = t.tr("Field value", "字段内容");
                            f_col = f_col.child(note_editor(input, lbl, opts.focused, t));
                        } else {
                            let a = anchor.clone();
                            let d = review.digest.clone();
                            let k = field.key.clone();
                            let init = field.default_text.clone();
                            let ph = match field.format.as_deref() {
                                Some(fmt) => format!("{} ({fmt})", field.title),
                                None if field.field_type == "integer" => {
                                    t.tr("Enter integer…", "输入整数…").to_owned()
                                }
                                None if field.field_type == "number" => {
                                    t.tr("Enter number…", "输入数字…").to_owned()
                                }
                                _ => t.tr("Enter value…", "输入内容…").to_owned(),
                            };
                            let shown = init
                                .clone()
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| ph.clone());
                            f_col = f_col.child(
                                row()
                                    .id(("rv-wf-txt", base_key | (f_idx as u64)))
                                    .role(Role::Button)
                                    .aria_label(shown.clone())
                                    .h(px(26.0))
                                    .px(px(8.0))
                                    .rounded(px(5.0))
                                    .bg(t.c("bg-surface"))
                                    .border_1()
                                    .border_color(t.c("border-default"))
                                    .cursor_pointer()
                                    .text_size(px(11.5))
                                    .text_color(if init.is_some() {
                                        t.c("text-primary")
                                    } else {
                                        t.c("thread-muted")
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                        window.prevent_default();
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.open_work_form_text(
                                            CardTarget {
                                                session_ix,
                                                anchor: a.clone(),
                                                digest: d.clone(),
                                            },
                                            WorkFormTextEdit {
                                                key: k.clone(),
                                                initial: init.clone(),
                                                placeholder: ph.clone(),
                                            },
                                            window,
                                            cx,
                                        );
                                    }))
                                    .child(shown),
                            );
                        }
                    }
                }
                f_box = f_box.child(f_col);
            }
            card = card.child(f_box);
        } else if elic.kind == "url" {
            let origin_text = elic
                .origin
                .as_deref()
                .unwrap_or_else(|| t.tr("Unsafe or unavailable origin", "不安全或不可用的来源"));
            let hint = if elic.can_open {
                t.tr(
                    "Clicking Open will approve once and launch your system browser.",
                    "点击打开将允许一次并启动系统浏览器完成授权。",
                )
            } else {
                t.tr(
                    "Opening external links is unavailable here; you can decline.",
                    "当前环境不支持打开外部授权链接，可安全拒绝。",
                )
            };
            card = card.child(
                col()
                    .w_full()
                    .min_w_0()
                    .gap(px(4.0))
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(7.0))
                    .bg(t.c("bg-subtle"))
                    .child(
                        div()
                            .font_family(opts.code_family)
                            .text_size(px(11.5))
                            .text_color(t.c("text-primary"))
                            .child(format!("{} · {origin_text}", elic.server)),
                    )
                    .when(!elic.message.is_empty(), |c| {
                        c.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(t.c("text-secondary"))
                                .child(elic.message.clone()),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(t.c("thread-muted"))
                            .child(hint),
                    ),
            );
        }
    }

    // Expandable decision options section (with historical version switcher when history exists)
    let mut viewing_old_decision = false;
    if !review.options.is_empty() {
        let toggle_key = ((opts.session_ix as u64) << 32) | (opts.msg_ix as u64);
        let toggle_anchor = anchor_str.map(str::to_owned);
        let session_ix = opts.session_ix;
        let viewing_ver = controls.and_then(|c| c.decision_view_version);
        let history_snap = viewing_ver.and_then(|v| {
            review
                .decision_versions
                .iter()
                .find(|snap| snap.version == v)
        });
        viewing_old_decision = history_snap.is_some();
        let shown_options: &[ReviewOption] = history_snap
            .map(|snap| snap.options.as_slice())
            .unwrap_or(review.options.as_slice());

        let opt_header = if options_expanded {
            if t.zh {
                format!("收起 {} 个候选方案", shown_options.len())
            } else {
                format!("Hide {} options", shown_options.len())
            }
        } else if t.zh {
            format!("展开 {} 个候选方案", shown_options.len())
        } else {
            format!("Show {} options", shown_options.len())
        };

        let mut opt_section = col().w_full().min_w_0().gap(px(6.0));
        if !review.decision_versions.is_empty()
            && let Some(ver_anchor) = anchor_str.map(str::to_owned)
        {
            let base_key = ((opts.session_ix as u64) << 32) | ((opts.msg_ix as u64) << 8);
            let mut ver_bar = row()
                .w_full()
                .min_w_0()
                .flex_wrap()
                .gap(px(5.0))
                .items_center();
            ver_bar = ver_bar.child(
                div()
                    .text_size(px(11.0))
                    .text_color(t.c("thread-muted"))
                    .child(t.tr("Versions:", "版本切换：")),
            );
            for (i, snap) in review.decision_versions.iter().enumerate() {
                let active = history_snap.is_some_and(|s| s.version == snap.version);
                let a = ver_anchor.clone();
                let d = review.digest.clone();
                let ver = snap.version;
                let lbl = format!("v{ver}");
                ver_bar = ver_bar.child(
                    row()
                        .id(("rv-dec-ver", base_key | (i as u64)))
                        .role(Role::Button)
                        .aria_label(lbl.clone())
                        .h(px(22.0))
                        .px(px(7.0))
                        .rounded(px(5.0))
                        .bg(if active {
                            t.c("control-on-tint")
                        } else {
                            t.c("bg-subtle")
                        })
                        .border_1()
                        .border_color(if active {
                            t.c("control-on")
                        } else {
                            t.c("border-default")
                        })
                        .cursor_pointer()
                        .text_size(px(11.0))
                        .text_color(if active {
                            t.c("control-on")
                        } else {
                            t.c("text-secondary")
                        })
                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.set_review_decision_version(
                                session_ix,
                                a.clone(),
                                d.clone(),
                                Some(ver),
                                cx,
                            );
                        }))
                        .child(lbl),
                );
            }
            let cur_ver = review.version.unwrap_or(1);
            let cur_active = history_snap.is_none();
            let cur_lbl = if t.zh {
                format!("v{cur_ver}（当前）")
            } else {
                format!("v{cur_ver} (current)")
            };
            let a = ver_anchor.clone();
            let d = review.digest.clone();
            ver_bar = ver_bar.child(
                row()
                    .id(("rv-dec-ver-cur", base_key))
                    .role(Role::Button)
                    .aria_label(cur_lbl.clone())
                    .h(px(22.0))
                    .px(px(7.0))
                    .rounded(px(5.0))
                    .bg(if cur_active {
                        t.c("control-on-tint")
                    } else {
                        t.c("bg-subtle")
                    })
                    .border_1()
                    .border_color(if cur_active {
                        t.c("control-on")
                    } else {
                        t.c("border-default")
                    })
                    .cursor_pointer()
                    .text_size(px(11.0))
                    .text_color(if cur_active {
                        t.c("control-on")
                    } else {
                        t.c("text-secondary")
                    })
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.set_review_decision_version(
                            session_ix,
                            a.clone(),
                            d.clone(),
                            None,
                            cx,
                        );
                    }))
                    .child(cur_lbl),
            );
            opt_section = opt_section.child(ver_bar);
        }

        if let Some(snap) = history_snap {
            let (hist_status, _, _) = status_badge(ReviewKind::Decision, snap.status, t);
            let cur_ver = review.version.unwrap_or(1);
            let back_label = if t.zh {
                format!("返回最新 v{cur_ver}")
            } else {
                format!("Back to v{cur_ver}")
            };
            let back_anchor = anchor_str.map(str::to_owned);
            let back_digest = review.digest.clone();
            let back_key = ((opts.session_ix as u64) << 32) | (opts.msg_ix as u64);
            opt_section = opt_section.child(
                row()
                    .w_full()
                    .min_w_0()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(6.0))
                    .items_center()
                    .px(px(8.0))
                    .py(px(5.0))
                    .rounded(px(5.0))
                    .bg(t.c("bg-subtle"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.0))
                            .text_color(t.c("thread-muted"))
                            .child(format!(
                                "v{} · {} · {} — {}",
                                snap.version, snap.title, hist_status, snap.summary
                            )),
                    )
                    .when_some(back_anchor, |r, a| {
                        r.child(
                            row()
                                .id(("rv-dec-back", back_key))
                                .role(Role::Button)
                                .aria_label(back_label.clone())
                                .flex_none()
                                .h(px(22.0))
                                .px(px(7.0))
                                .rounded(px(5.0))
                                .bg(t.c("bg-surface"))
                                .border_1()
                                .border_color(t.c("border-default"))
                                .cursor_pointer()
                                .text_size(px(11.0))
                                .text_color(t.c("control-on"))
                                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.set_review_decision_version(
                                        session_ix,
                                        a.clone(),
                                        back_digest.clone(),
                                        None,
                                        cx,
                                    );
                                }))
                                .child(back_label),
                        )
                    }),
            );
        }

        if toggle_anchor.is_some() {
            opt_section = opt_section.child(
                row()
                    .id(("rv-opts-toggle", toggle_key))
                    .role(Role::Button)
                    .aria_label(opt_header.clone())
                    .gap(px(4.0))
                    .items_center()
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("control-on"))
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if let Some(anchor) = toggle_anchor.clone() {
                            this.toggle_review_options(session_ix, anchor, cx);
                        }
                    }))
                    .child(icon(
                        if options_expanded {
                            "ArrowDown01Icon"
                        } else {
                            "ArrowRight01Icon"
                        },
                        12.0,
                        t.c("control-on"),
                    ))
                    .child(opt_header),
            );
        }

        if options_expanded {
            let can_select = history_snap.is_none()
                && pending
                && opts.live_ready
                && anchor_str.is_some()
                && opts.focused
                && !in_flight
                && awaiting.is_none();
            let mut opt_box = col()
                .w_full()
                .min_w_0()
                .rounded(px(7.0))
                .bg(t.c("bg-code-block"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .p(px(8.0))
                .gap(px(6.0));
            let shown_ver = history_snap.map(|s| s.version);
            for (idx, option) in shown_options.iter().enumerate() {
                let is_sel = history_snap.is_none() && selected_option == Some(option.id.as_str());
                opt_box = opt_box.child(render_option_row(
                    OptionRowProps {
                        option,
                        selected: is_sel,
                        interactive: can_select,
                        digest: review.digest.clone(),
                        view_version: shown_ver,
                        idx,
                    },
                    state,
                    &opts,
                    cx,
                ));
            }
            opt_section = opt_section.child(opt_box);
        }

        card = card.child(opt_section);
    }

    // Optional bounded preview block (decision context / memory body / routine prompt / bot role)
    if let Some(preview) = review.preview.as_ref().filter(|p| !p.is_empty()) {
        let (shown_text, collapsible) = preview_excerpt(preview, preview_expanded);
        let toggle_key = ((opts.session_ix as u64) << 32) | (opts.msg_ix as u64);
        let toggle_anchor = anchor_str.map(str::to_owned);
        let session_ix = opts.session_ix;
        let toggle_label = if preview_expanded {
            t.tr("Show less", "收起预览")
        } else {
            t.tr("Show full content", "展开完整内容")
        };

        card = card.child(
            col()
                .w_full()
                .min_w_0()
                .rounded(px(6.0))
                .bg(t.c("bg-subtle"))
                .px(px(10.0))
                .py(px(8.0))
                .gap(px(6.0))
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .font_family(opts.code_family)
                        .text_size(px((t.ui - 1.0).max(11.0)))
                        .line_height(px(18.0))
                        .text_color(t.c("text-secondary"))
                        .child(shown_text),
                )
                .when(collapsible && toggle_anchor.is_some(), |d| {
                    d.child(
                        row()
                            .id(("rv-prev", toggle_key))
                            .role(Role::Button)
                            .aria_label(toggle_label)
                            .gap(px(4.0))
                            .items_center()
                            .cursor_pointer()
                            .text_size(px(11.5))
                            .text_color(t.c("control-on"))
                            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                window.prevent_default();
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if let Some(anchor) = toggle_anchor.clone() {
                                    this.toggle_review_preview(session_ix, anchor, cx);
                                }
                            }))
                            .child(icon(
                                if preview_expanded {
                                    "ArrowDown01Icon"
                                } else {
                                    "ArrowRight01Icon"
                                },
                                12.0,
                                t.c("control-on"),
                            ))
                            .child(toggle_label),
                    )
                }),
        );
    }

    // Inline note / revision input drawer (for decision cards)
    if let Some(draft) = note_draft
        && pending
        && let Some(anchor) = anchor_str.map(str::to_owned)
        && opts.live_ready
        && !in_flight
        && awaiting.is_none()
    {
        let key = ((opts.session_ix as u64) << 32) | (opts.msg_ix as u64);
        let session_ix = opts.session_ix;
        let msg_ix = opts.msg_ix;
        let close_anchor = anchor.clone();
        let submit_digest = review.digest.clone();
        let is_revise = draft.mode == NoteMode::Revise;
        let work_note_opt = if review.kind == ReviewKind::BotWorkRequest {
            controls.and_then(|c| c.work_note_option_id.clone())
        } else {
            None
        };
        let field_label = if is_revise {
            t.tr("Revision feedback (required)", "修改要求（必填）")
        } else if work_note_opt.is_some() {
            t.tr("Feedback note (optional)", "回复说明（可选）")
        } else {
            t.tr("Optional note for your decision", "附加备注（可选）")
        };

        card = card.child(
            col()
                .w_full()
                .min_w_0()
                .gap(px(6.0))
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(7.0))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(if draft.missing_note {
                    t.c("danger")
                } else {
                    t.c("border-default")
                })
                .child(
                    div()
                        .text_size(px(t.ui - 1.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-secondary"))
                        .child(field_label),
                )
                .child(note_editor(&draft.input, field_label, opts.focused, t))
                .when(draft.missing_note, |d| {
                    d.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("danger"))
                            .child(t.tr(
                                "Enter revision instructions before sending.",
                                "请填写修改说明后再提交。",
                            )),
                    )
                })
                .child(
                    row()
                        .w_full()
                        .flex_wrap()
                        .justify_end()
                        .gap(px(8.0))
                        .child(
                            row()
                                .id(("rv-note-close", key))
                                .role(Role::Button)
                                .aria_label(t.tr("Close note", "关闭备注"))
                                .h(px(26.0))
                                .px(px(9.0))
                                .rounded(px(6.0))
                                .bg(t.c("bg-surface"))
                                .border_1()
                                .border_color(t.c("border-default"))
                                .cursor_pointer()
                                .text_size(px(11.5))
                                .text_color(t.c("text-primary"))
                                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.close_review_note(session_ix, &close_anchor, cx);
                                }))
                                .child(if is_revise {
                                    t.tr("Cancel", "取消")
                                } else {
                                    t.tr("Hide note", "收起备注")
                                }),
                        )
                        .when_some(work_note_opt, |d, opt_id| {
                            let send_label = t.tr("Send response", "发送回复");
                            let send_anchor = anchor.clone();
                            let send_digest = submit_digest.clone();
                            d.child(
                                row()
                                    .id(("rv-work-note-send", key))
                                    .role(Role::Button)
                                    .aria_label(send_label)
                                    .gap(px(5.0))
                                    .h(px(26.0))
                                    .px(px(11.0))
                                    .rounded(px(6.0))
                                    .bg(t.c("control-on"))
                                    .cursor_pointer()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("primary-foreground"))
                                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                        window.prevent_default();
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        let Some(note) = this.read_optional_review_note(
                                            session_ix,
                                            &send_anchor,
                                            &send_digest,
                                            cx,
                                        ) else {
                                            return;
                                        };
                                        this.send_review_decision(
                                            ReviewDecisionRequest {
                                                session_ix,
                                                msg_ix,
                                                anchor: send_anchor.clone(),
                                                digest: send_digest.clone(),
                                                decision: ReviewDecision::Pick,
                                                option_id: Some(opt_id.clone()),
                                                note,
                                                action_id: None,
                                                state: None,
                                            },
                                            cx,
                                        );
                                    }))
                                    .child(icon("Tick02Icon", 12.5, t.c("primary-foreground")))
                                    .child(send_label),
                            )
                        })
                        .when(is_revise, |d| {
                            let send_label = t.tr("Send revision", "提交修改要求");
                            d.child(
                                row()
                                    .id(("rv-note-send", key))
                                    .role(Role::Button)
                                    .aria_label(send_label)
                                    .gap(px(5.0))
                                    .h(px(26.0))
                                    .px(px(11.0))
                                    .rounded(px(6.0))
                                    .bg(t.c("control-on"))
                                    .cursor_pointer()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("primary-foreground"))
                                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                        window.prevent_default();
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.submit_review_revise(
                                            session_ix,
                                            msg_ix,
                                            anchor.clone(),
                                            submit_digest.clone(),
                                            window,
                                            cx,
                                        );
                                    }))
                                    .child(icon("Tick02Icon", 12.5, t.c("primary-foreground")))
                                    .child(send_label),
                            )
                        }),
                ),
        );
    }

    // Structured Bot delivery checks, rule, and pipeline steps
    if let Some(cfg) = review.bot_delivery.as_ref()
        && (!cfg.checks.is_empty()
            || !cfg.steps.is_empty()
            || cfg.rule.is_some()
            || cfg.no_rule
            || cfg.stuck_step.is_some())
    {
        let mut dl_box = col()
            .w_full()
            .min_w_0()
            .gap(px(6.0))
            .px(px(10.0))
            .py(px(8.0))
            .rounded(px(7.0))
            .bg(t.c("bg-subtle"));

        if !cfg.checks.is_empty() {
            let mut chk_row = row()
                .w_full()
                .min_w_0()
                .flex_wrap()
                .gap(px(6.0))
                .items_center();
            for chk in &cfg.checks {
                let text = match chk.count {
                    Some(n) => format!("{} ({n})", chk.name),
                    None => chk.name.clone(),
                };
                let color = if chk.ok {
                    t.c("success")
                } else {
                    t.c("danger")
                };
                chk_row = chk_row.child(
                    row()
                        .gap(px(4.0))
                        .px(px(6.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .bg(t.c("bg-surface"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .text_size(px(11.0))
                        .text_color(color)
                        .child(icon(
                            if chk.ok { "Tick02Icon" } else { "Cancel01Icon" },
                            11.5,
                            color,
                        ))
                        .child(text),
                );
            }
            if let Some(ms) = cfg.checks_ms.filter(|&m| m > 0) {
                let dur = if ms >= 1000 {
                    format!("{:.1}s", ms as f64 / 1000.0)
                } else {
                    format!("{ms}ms")
                };
                chk_row = chk_row.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(t.c("thread-muted"))
                        .child(dur),
                );
            }
            dl_box = dl_box.child(chk_row);
        }

        if let Some(rule) = cfg.rule.as_deref() {
            dl_box = dl_box.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-secondary"))
                    .child(if t.zh {
                        format!("交付规则：{rule}")
                    } else {
                        format!("Delivery rule: {rule}")
                    }),
            );
        } else if cfg.no_rule {
            dl_box = dl_box.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-secondary"))
                    .child(t.tr(
                        "No automatic delivery rule for this project. Choose how to handle the worktree changes below.",
                        "此项目未配置自动交付规则，请在下方选择如何处理工作树中的代码更改。",
                    )),
            );
        }

        if !cfg.steps.is_empty() {
            let mut steps_row = row()
                .w_full()
                .min_w_0()
                .flex_wrap()
                .gap(px(5.0))
                .items_center();
            for step in &cfg.steps {
                let label = match step.kind.as_str() {
                    "push" => t.tr("Push", "推送").to_owned(),
                    "pr" => match step.pr {
                        Some(n) => format!("PR #{n}"),
                        None => t.tr("Open PR", "创建 PR").to_owned(),
                    },
                    "ci" => match (step.state.as_str(), step.passed, step.total) {
                        ("running", Some(p), Some(tot)) => format!("CI {p}/{tot}"),
                        _ => "CI".to_owned(),
                    },
                    "merge" => match step.into.as_deref().or(cfg.base.as_deref()) {
                        Some(b) => {
                            if t.zh {
                                format!("合并到 {b}")
                            } else {
                                format!("Merge → {b}")
                            }
                        }
                        None => t.tr("Merge", "合并").to_owned(),
                    },
                    "cleanup" => t.tr("Cleanup", "清理工作树").to_owned(),
                    other => other.to_owned(),
                };
                let (glyph, color) = match step.state.as_str() {
                    "done" => ("Tick02Icon", t.c("success")),
                    "failed" => ("Cancel01Icon", t.c("danger")),
                    "running" => ("Clock01Icon", t.c("control-on")),
                    _ => ("Clock01Icon", t.c("thread-muted")),
                };
                steps_row = steps_row.child(
                    row()
                        .gap(px(4.0))
                        .px(px(6.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .bg(t.c("bg-surface"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .text_size(px(11.0))
                        .text_color(color)
                        .child(icon(glyph, 11.0, color))
                        .child(label),
                );
            }
            dl_box = dl_box.child(steps_row);
        }

        if let Some(stuck) = cfg.stuck_step.as_deref() {
            let text = if cfg.stuck_failed {
                if t.zh {
                    format!("交付步骤“{stuck}”失败，可在下方重新选择合并、创建 PR 或丢弃。")
                } else {
                    format!(
                        "Delivery step \"{stuck}\" failed. Choose Merge, Push & PR, or Discard below."
                    )
                }
            } else if t.zh {
                format!("交付停留在“{stuck}”步骤，可在下方手动完成或丢弃。")
            } else {
                format!(
                    "Delivery stopped at \"{stuck}\". Choose an action below to finish or discard."
                )
            };
            dl_box = dl_box.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("danger"))
                    .child(text),
            );
        }

        card = card.child(dl_box);
    }

    // HandoffResultCard: rich Bot handoff return card (result, files, duration, privacy footer)
    if let Some(hr) = review.bot_handoff_result.as_ref() {
        let base_key = ((opts.session_ix as u64) << 32) | ((opts.msg_ix as u64) << 8);
        let session_ix = opts.session_ix;
        let links_interactive = opts.live_ready && anchor_str.is_some() && opts.focused;
        let open_bot_anchor = anchor_str.map(str::to_owned);
        let open_bot_digest = review.digest.clone();
        let status_verb = if hr.failed {
            t.tr("failed on", "执行失败：")
        } else {
            t.tr("replied on", "已回复：")
        };
        let mut hr_box = col()
            .w_full()
            .min_w_0()
            .gap(px(8.0))
            .px(px(10.0))
            .py(px(9.0))
            .rounded(px(7.0))
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(if hr.failed {
                t.c("danger").opacity(0.45)
            } else {
                t.c("border-subtle")
            });

        hr_box = hr_box.child(
            row()
                .w_full()
                .min_w_0()
                .justify_between()
                .gap(px(8.0))
                .items_center()
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .flex_wrap()
                        .gap(px(5.0))
                        .items_center()
                        .child(
                            row()
                                .id(("rv-hr-bot", base_key))
                                .role(Role::Button)
                                .aria_label(hr.bot_name.clone())
                                .gap(px(4.0))
                                .px(px(6.0))
                                .py(px(2.0))
                                .rounded(px(5.0))
                                .bg(t.c("bg-surface"))
                                .border_1()
                                .border_color(t.c("border-default"))
                                .text_size(px(t.ui - 0.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("control-on"))
                                .when(links_interactive, |btn| {
                                    btn.cursor_pointer()
                                        .hover(|s| s.border_color(t.c("control-on")))
                                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                            window.prevent_default();
                                            cx.stop_propagation();
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            if let Some(a) = open_bot_anchor.clone() {
                                                this.open_review_bot_link(
                                                    CardTarget {
                                                        session_ix,
                                                        anchor: a,
                                                        digest: open_bot_digest.clone(),
                                                    },
                                                    "open_bot".into(),
                                                    cx,
                                                );
                                            }
                                        }))
                                })
                                .child(icon("BotIcon", 12.0, t.c("control-on")))
                                .child(hr.bot_name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(t.ui - 0.5))
                                .text_color(if hr.failed {
                                    t.c("danger")
                                } else {
                                    t.c("text-secondary")
                                })
                                .child(format!("{status_verb} {}", hr.title)),
                        ),
                )
                .when(hr.took_ms > 0, |r| {
                    r.child(
                        div()
                            .flex_none()
                            .text_size(px(11.0))
                            .text_color(t.c("thread-muted"))
                            .child(format_handoff_duration(hr.took_ms, t.zh)),
                    )
                }),
        );

        if let Some(body) = hr.result.as_deref().filter(|s| !s.is_empty()) {
            hr_box = hr_box.child(
                div()
                    .w_full()
                    .min_w_0()
                    .px(px(9.0))
                    .py(px(7.0))
                    .rounded(px(6.0))
                    .bg(t.c("bg-surface"))
                    .text_size(px(t.ui - 0.5))
                    .text_color(if hr.failed {
                        t.c("danger")
                    } else {
                        t.c("text-primary")
                    })
                    .child(body.to_owned()),
            );
            if hr.result_truncated {
                hr_box = hr_box.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(t.c("thread-muted"))
                        .child(t.tr(
                            "Long handoff result clipped in preview.",
                            "较长的交接结果已在预览中截断。",
                        )),
                );
            }
        } else {
            hr_box = hr_box.child(
                div()
                    .text_size(px(t.ui - 1.0))
                    .text_color(t.c("thread-muted"))
                    .child(t.tr("No text returned.", "未返回文本内容。")),
            );
        }

        if !hr.files.is_empty() {
            let mut files_row = row()
                .w_full()
                .min_w_0()
                .flex_wrap()
                .gap(px(6.0))
                .items_center();
            for file in &hr.files {
                let file_anchor = anchor_str.map(str::to_owned);
                let file_digest = review.digest.clone();
                let file_key = format!("handoff_file:{}", file.index);
                let glyph = if file.is_image {
                    "Image01Icon"
                } else {
                    "File02Icon"
                };
                let size_str = format_handoff_bytes(file.bytes);
                files_row = files_row.child(
                    row()
                        .id(("rv-hr-file", base_key | (file.index as u64)))
                        .role(Role::Button)
                        .aria_label(format!("{} ({size_str})", file.name))
                        .gap(px(5.0))
                        .h(px(26.0))
                        .px(px(8.0))
                        .rounded(px(5.0))
                        .bg(t.c("bg-surface"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .text_size(px(11.5))
                        .text_color(t.c("text-primary"))
                        .when(links_interactive, |btn| {
                            btn.cursor_pointer()
                                .hover(|s| s.border_color(t.c("control-on")))
                                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    if let Some(a) = file_anchor.clone() {
                                        this.open_review_bot_link(
                                            CardTarget {
                                                session_ix,
                                                anchor: a,
                                                digest: file_digest.clone(),
                                            },
                                            file_key.clone(),
                                            cx,
                                        );
                                    }
                                }))
                        })
                        .child(icon(glyph, 12.5, t.c("control-on")))
                        .child(file.name.clone())
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(t.c("thread-muted"))
                                .child(size_str),
                        ),
                );
            }
            hr_box = hr_box.child(files_row);
        }

        let privacy_note = if t.zh {
            format!(
                "仅你可见此交接结果；{} 的其余内容不会暴露给当前会话。",
                hr.bot_name
            )
        } else {
            format!(
                "Only you see this result; nothing else from {} is shared with this session.",
                hr.bot_name
            )
        };
        hr_box = hr_box.child(
            row()
                .w_full()
                .min_w_0()
                .gap(px(5.0))
                .items_center()
                .text_size(px(11.0))
                .text_color(t.c("thread-muted"))
                .child(icon("LockIcon", 11.5, t.c("thread-muted")))
                .child(div().flex_1().min_w_0().child(privacy_note)),
        );

        card = card.child(hr_box);
    }

    // Bot navigation & session links (Open Bot, Open work session, Copy as my session, job rows)
    if !review.bot_links.is_empty() && review.bot_handoff_result.is_none() {
        let base_key = ((opts.session_ix as u64) << 32) | ((opts.msg_ix as u64) << 8);
        let session_ix = opts.session_ix;
        let links_interactive = opts.live_ready && anchor_str.is_some() && opts.focused;
        let mut links_col = col().w_full().min_w_0().gap(px(5.0));
        for (idx, link) in review.bot_links.iter().enumerate() {
            let can_click = link.clickable && links_interactive;
            let click_anchor = anchor_str.map(str::to_owned);
            let click_digest = review.digest.clone();
            let click_key = link.key.clone();
            let prefix = match (review.kind, link.kind.as_str()) {
                (ReviewKind::BotWorkRequest, "session") => t.tr("Work session:", "来源工作会话："),
                (_, "memory") => t.tr("Open in Memory:", "查看 / 编辑记忆："),
                (_, "bot") => t.tr("Open Bot:", "打开 Bot："),
                (_, "copy_session" | "edit_bot_create") => "",
                _ => t.tr("Session:", "打开会话："),
            };
            let title_text = if link.kind == "copy_session" {
                t.tr("Copy as my session", "复制为我的会话").to_owned()
            } else if link.kind == "edit_bot_create" {
                t.tr("Edit first", "先编辑再创建").to_owned()
            } else if prefix.is_empty() {
                link.label.clone()
            } else {
                format!("{prefix} {}", link.label)
            };
            let glyph = match link.kind.as_str() {
                "memory" => "AiBrain01Icon",
                "bot" => "BotIcon",
                "copy_session" => "Copy01Icon",
                "edit_bot_create" => "Edit02Icon",
                _ => "ArrowUpRight01Icon",
            };
            links_col = links_col.child(
                row()
                    .id(("rv-bot-link", base_key | (idx as u64)))
                    .role(Role::Button)
                    .aria_label(title_text.clone())
                    .w_full()
                    .min_w_0()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(9.0))
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .bg(t.c("bg-subtle"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .when(can_click, |d| {
                        d.cursor_pointer()
                            .hover(|s| s.border_color(t.c("control-on")))
                            .when(opts.focused, |b| {
                                b.focusable()
                                    .tab_stop(true)
                                    .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
                            })
                            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                window.prevent_default();
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if let Some(a) = click_anchor.clone() {
                                    this.open_review_bot_link(
                                        CardTarget {
                                            session_ix,
                                            anchor: a,
                                            digest: click_digest.clone(),
                                        },
                                        click_key.clone(),
                                        cx,
                                    );
                                }
                            }))
                    })
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(6.0))
                            .items_center()
                            .child(icon(
                                glyph,
                                13.0,
                                if can_click {
                                    t.c("control-on")
                                } else {
                                    t.c("thread-muted")
                                },
                            ))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(1.0))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(t.ui - 0.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(if can_click {
                                                t.c("text-primary")
                                            } else {
                                                t.c("thread-muted")
                                            })
                                            .child(title_text),
                                    )
                                    .when_some(
                                        link.meta.as_deref().filter(|s| !s.is_empty()),
                                        |c, meta| {
                                            c.child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(11.0))
                                                    .text_color(t.c("thread-muted"))
                                                    .child(meta.to_owned()),
                                            )
                                        },
                                    ),
                            ),
                    )
                    .when_some(link.status.as_deref().filter(|s| !s.is_empty()), |r, st| {
                        r.child(
                            div()
                                .flex_none()
                                .px(px(6.0))
                                .py(px(1.0))
                                .rounded(px(4.0))
                                .bg(t.c("bg-surface"))
                                .text_size(px(10.5))
                                .text_color(t.c("text-secondary"))
                                .child(st.to_owned()),
                        )
                    }),
            );
        }
        card = card.child(links_col);
    }

    // Unsupported / incomplete scope notice (omit legacy UnsupportedKind when HTML window entry is active)
    if let Some(reason) = review.unsupported
        && !(html_openable && reason == ReviewUnsupported::UnsupportedKind)
    {
        card = card.child(
            row()
                .w_full()
                .min_w_0()
                .gap(px(6.0))
                .items_center()
                .text_size(px(t.ui - 1.0))
                .text_color(t.c("thread-muted"))
                .child(icon("InformationCircleIcon", 13.0, t.c("thread-muted")))
                .child(div().flex_1().min_w_0().child(unsupported_text(reason, t))),
        );
    }

    // Error state with explicit Retry button
    if let Some(err) = card_error {
        let retry_key = ((opts.session_ix as u64) << 32) | (opts.msg_ix as u64);
        let retry_anchor = anchor_str.map(str::to_owned);
        let retry_digest = review.digest.clone();
        let retry_decision = err.decision;
        let retry_option = selected_option.map(str::to_owned);
        let session_ix = opts.session_ix;
        let msg_ix = opts.msg_ix;
        let is_html_card = review.kind == ReviewKind::Genui
            && active_genui.is_some_and(|g| g.mode == GenUiMode::Html);
        let can_retry = opts.live_ready
            && retry_anchor.is_some()
            && !in_flight
            && html_view.is_none()
            && retry_decision != ReviewDecision::Submit
            && (!is_html_card || retry_decision == ReviewDecision::Dismiss)
            && review.actions.iter().any(|a| a.id == retry_decision)
            && (retry_decision != ReviewDecision::Pick || retry_option.is_some());

        card = card.child(
            row()
                .w_full()
                .min_w_0()
                .gap(px(8.0))
                .px(px(10.0))
                .py(px(7.0))
                .rounded(px(6.0))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("danger").opacity(0.4))
                .items_center()
                .child(icon("Alert02Icon", 13.5, t.c("danger")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(t.ui - 1.0))
                        .text_color(t.c("danger"))
                        .child(error_text(&err.code, t)),
                )
                .when(can_retry, |d| {
                    let retry_label = t.tr("Retry", "重试");
                    d.child(
                        row()
                            .id(("rv-retry", retry_key))
                            .role(Role::Button)
                            .aria_label(retry_label)
                            .gap(px(4.0))
                            .h(px(24.0))
                            .px(px(8.0))
                            .rounded(px(5.0))
                            .bg(t.c("bg-surface"))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .cursor_pointer()
                            .text_size(px(11.5))
                            .text_color(t.c("text-primary"))
                            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                window.prevent_default();
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                let Some(anchor) = retry_anchor.clone() else {
                                    return;
                                };
                                if retry_decision == ReviewDecision::Revise {
                                    this.handle_review_revise_click(
                                        session_ix,
                                        msg_ix,
                                        anchor,
                                        retry_digest.clone(),
                                        window,
                                        cx,
                                    );
                                    return;
                                }
                                if retry_decision == ReviewDecision::Save {
                                    this.save_genui_draft(
                                        session_ix,
                                        msg_ix,
                                        anchor,
                                        retry_digest.clone(),
                                        cx,
                                    );
                                    return;
                                }
                                let note = if matches!(
                                    retry_decision,
                                    ReviewDecision::Pick | ReviewDecision::None
                                ) {
                                    let Some(note) = this.read_optional_review_note(
                                        session_ix,
                                        &anchor,
                                        &retry_digest,
                                        cx,
                                    ) else {
                                        return;
                                    };
                                    note
                                } else {
                                    None
                                };
                                this.send_review_decision(
                                    ReviewDecisionRequest {
                                        session_ix,
                                        msg_ix,
                                        anchor,
                                        digest: retry_digest.clone(),
                                        decision: retry_decision,
                                        option_id: if retry_decision == ReviewDecision::Pick {
                                            retry_option.clone()
                                        } else {
                                            None
                                        },
                                        note,
                                        action_id: None,
                                        state: None,
                                    },
                                    cx,
                                );
                            }))
                            .child(icon("RefreshIcon", 12.0, t.c("text-secondary")))
                            .child(retry_label),
                    )
                }),
        );
    }

    if review.kind == ReviewKind::ProblemReport && pending && state.is_remote_workspace() {
        card = card.child(
            row()
                .w_full()
                .min_w_0()
                .gap(px(6.0))
                .items_center()
                .text_size(px(t.ui - 1.0))
                .text_color(t.c("thread-muted"))
                .child(icon("InformationCircleIcon", 13.0, t.c("thread-muted")))
                .child(div().flex_1().min_w_0().child(t.tr(
                    "Problem reports can only be sent or saved from a local workspace. You can choose Don't send.",
                    "问题报告仅支持在本地工作区发送或保存，可选择暂不发送。",
                ))),
        );
    }

    // Footer: loading, awaiting host sync, HTML window lifecycle, or direct action buttons
    if report_dialog_open {
        card = card.child(
            row()
                .w_full()
                .gap(px(6.0))
                .items_center()
                .text_size(px(t.ui - 1.0))
                .text_color(t.c("thread-muted"))
                .child(icon("Clock01Icon", 13.0, t.c("control-on")))
                .child(t.tr(
                    "Choose where to save the report locally…",
                    "请选择本地路径保存问题报告…",
                )),
        );
    } else if in_flight || matches!(html_view, Some(HtmlCardView::Answering(_))) {
        let busy_text = if matches!(html_view, Some(HtmlCardView::Answering(_))) {
            t.tr("Submitting card result…", "正在回传卡片结果…")
        } else {
            t.tr("Submitting decision…", "正在提交到主机…")
        };
        card = card.child(
            row()
                .w_full()
                .gap(px(6.0))
                .items_center()
                .text_size(px(t.ui - 1.0))
                .text_color(t.c("thread-muted"))
                .child(icon("Clock01Icon", 13.0, t.c("thread-muted")))
                .child(busy_text),
        );
    } else if awaiting.is_some() {
        card = card.child(
            row()
                .w_full()
                .gap(px(6.0))
                .items_center()
                .text_size(px(t.ui - 1.0))
                .text_color(t.c("success"))
                .child(icon("CheckmarkCircle02Icon", 13.0, t.c("success")))
                .child(t.tr(
                    "Submitted to host, waiting for thread update…",
                    "主机已应答，等待会话状态同步…",
                )),
        );
    } else if matches!(
        html_view,
        Some(HtmlCardView::Opening | HtmlCardView::WindowOpen)
    ) {
        let key = ((opts.session_ix as u64) << 32) | (opts.msg_ix as u64);
        let is_open = matches!(html_view, Some(HtmlCardView::WindowOpen));
        #[cfg(windows)]
        if is_open && let Some((surface, height)) = state.html.surface() {
            card = card.child(
                div()
                    .w_full()
                    .h(px(height))
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(surface.element(t)),
            );
        }
        let status_label = if cfg!(windows) && is_open {
            t.tr("Offline interactive card", "离线交互卡片")
        } else if is_open {
            t.tr(
                "Isolated interactive window is open — submit, save, or close there.",
                "独立交互窗口已打开 — 请在窗口中提交、保存或关闭。",
            )
        } else {
            t.tr("Opening interactive card…", "正在打开交互卡片…")
        };
        let abort_label = if cfg!(windows) && is_open {
            t.tr("Close card", "关闭卡片")
        } else if is_open {
            t.tr("Close window", "关闭窗口")
        } else {
            t.tr("Cancel", "取消")
        };
        card = card.child(
            row()
                .w_full()
                .min_w_0()
                .flex_wrap()
                .justify_between()
                .gap(px(8.0))
                .items_center()
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .gap(px(6.0))
                        .items_center()
                        .text_size(px(t.ui - 1.0))
                        .text_color(t.c("thread-muted"))
                        .child(icon("Clock01Icon", 13.0, t.c("control-on")))
                        .child(div().flex_1().min_w_0().child(status_label)),
                )
                .child(
                    row()
                        .id(("rv-g-html-abort", key))
                        .role(Role::Button)
                        .aria_label(abort_label)
                        .h(px(26.0))
                        .px(px(9.0))
                        .rounded(px(6.0))
                        .bg(t.c("bg-surface"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .cursor_pointer()
                        .text_size(px(11.5))
                        .text_color(t.c("text-primary"))
                        .when(opts.focused, |b| {
                            b.focusable()
                                .tab_stop(true)
                                .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
                        })
                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.cancel_live_review_html(cx);
                        }))
                        .child(abort_label),
                ),
        );
    } else if (!review.actions.is_empty() && !viewing_old_decision)
        || html_openable
        || active_genui.is_some_and(|g| g.can_promote)
    {
        let disabled = !opts.live_ready || anchor_str.is_none() || !opts.focused;
        let selected_owned = selected_option.map(str::to_owned);
        let mut bar = row().w_full().flex_wrap().justify_end().gap(px(8.0));

        if review.kind == ReviewKind::Genui
            && let Some(genui) = active_genui
        {
            if let Some(mode) = html_open_mode {
                let key = ((opts.session_ix as u64) << 32) | (opts.msg_ix as u64);
                let session_ix = opts.session_ix;
                let msg_ix = opts.msg_ix;
                let open_anchor = anchor_str.map(str::to_owned);
                let open_digest = review.digest.clone();
                let is_ro = mode == HtmlOpenMode::ReadOnly;
                let open_label = if is_ro {
                    t.tr("View card", "查看卡片")
                } else {
                    t.tr("Open interactive card", "打开交互卡片")
                };
                let (open_bg, open_fg, open_border) = if is_ro {
                    (t.c("bg-subtle"), t.c("text-primary"), t.c("border-default"))
                } else {
                    (
                        t.c("control-on"),
                        t.c("primary-foreground"),
                        t.c("control-on"),
                    )
                };
                let open_disabled = disabled || other_html_busy;
                bar = bar.child(
                    row()
                        .id(("rv-g-html-open", key))
                        .role(Role::Button)
                        .aria_label(open_label)
                        .gap(px(5.0))
                        .h(px(28.0))
                        .px(px(11.0))
                        .rounded(px(6.0))
                        .bg(open_bg)
                        .border_1()
                        .border_color(open_border)
                        .text_size(px(t.ui - 0.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(open_fg)
                        .when(open_disabled, |d| d.opacity(0.45))
                        .when(!open_disabled, |d| {
                            d.cursor_pointer()
                                .hover(|s| s.opacity(0.9))
                                .when(opts.focused, |b| {
                                    b.focusable()
                                        .tab_stop(true)
                                        .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
                                })
                                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    if let Some(a) = open_anchor.clone() {
                                        this.open_html_genui(
                                            session_ix,
                                            msg_ix,
                                            a,
                                            open_digest.clone(),
                                            cx,
                                        );
                                    }
                                }))
                        })
                        .child(icon("ArrowUpRight01Icon", 13.0, open_fg))
                        .child(open_label),
                );
            }

            if genui.can_promote && !genui.has_artifact {
                let key = ((opts.session_ix as u64) << 32) | (opts.msg_ix as u64);
                let session_ix = opts.session_ix;
                let msg_ix = opts.msg_ix;
                let promote_anchor = anchor_str.map(str::to_owned);
                let promote_digest = review.digest.clone();
                let promote_label = t.tr("Save as artifact", "保存为产物");
                bar = bar.child(
                    row()
                        .id(("rv-g-promote", key))
                        .role(Role::Button)
                        .aria_label(promote_label)
                        .gap(px(5.0))
                        .h(px(28.0))
                        .px(px(10.0))
                        .rounded(px(6.0))
                        .bg(t.c("bg-subtle"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .text_size(px(t.ui - 0.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .when(disabled, |d| d.opacity(0.45))
                        .when(!disabled, |d| {
                            d.cursor_pointer()
                                .hover(|s| s.opacity(0.9))
                                .when(opts.focused, |b| {
                                    b.focusable()
                                        .tab_stop(true)
                                        .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
                                })
                                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    if let Some(a) = promote_anchor.clone() {
                                        this.promote_genui_artifact(
                                            session_ix,
                                            msg_ix,
                                            a,
                                            promote_digest.clone(),
                                            cx,
                                        );
                                    }
                                }))
                        })
                        .child(icon("Layers01Icon", 13.0, t.c("text-primary")))
                        .child(promote_label),
                );
            }

            if genui.has_artifact
                && let Some((idx, open_action)) = review
                    .actions
                    .iter()
                    .enumerate()
                    .find(|(_, a)| a.id == ReviewDecision::Open)
            {
                bar = bar.child(render_action_button(
                    ActionButtonCtx {
                        review,
                        controls,
                        cloud_report_ready,
                        selected_option: None,
                    },
                    open_action,
                    &opts,
                    disabled,
                    idx,
                    cx,
                ));
            }

            if genui.can_save
                && genui.blocked_reasons.is_empty()
                && review.actions.iter().any(|a| a.id == ReviewDecision::Save)
            {
                let key = ((opts.session_ix as u64) << 32) | (opts.msg_ix as u64);
                let session_ix = opts.session_ix;
                let msg_ix = opts.msg_ix;
                let save_anchor = anchor_str.map(str::to_owned);
                let save_digest = review.digest.clone();
                let save_label = t.tr("Save draft", "保存草稿");
                bar = bar.child(
                    row()
                        .id(("rv-g-save", key))
                        .role(Role::Button)
                        .aria_label(save_label)
                        .gap(px(5.0))
                        .h(px(28.0))
                        .px(px(10.0))
                        .rounded(px(6.0))
                        .bg(t.c("bg-subtle"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .text_size(px(t.ui - 0.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .when(disabled, |d| d.opacity(0.45))
                        .when(!disabled, |d| {
                            d.cursor_pointer()
                                .hover(|s| s.opacity(0.9))
                                .when(opts.focused, |b| {
                                    b.focusable()
                                        .tab_stop(true)
                                        .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
                                })
                                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    if let Some(a) = save_anchor.clone() {
                                        this.save_genui_draft(
                                            session_ix,
                                            msg_ix,
                                            a,
                                            save_digest.clone(),
                                            cx,
                                        );
                                    }
                                }))
                        })
                        .child(save_label),
                );
            }

            if genui.blocked_reasons.is_empty()
                && review
                    .actions
                    .iter()
                    .any(|a| a.id == ReviewDecision::Submit)
            {
                for (idx, sub_action) in genui.submit_actions.iter().enumerate() {
                    if !sub_action.tab_scope.is_empty() {
                        continue;
                    }
                    let action_disabled =
                        disabled || is_submit_action_disabled(sub_action, genui, genui_draft, cx);
                    bar = bar.child(render_genui_submit_button(
                        sub_action,
                        review.digest.clone(),
                        &opts,
                        action_disabled,
                        idx,
                        cx,
                    ));
                }
            }

            if let Some((idx, dismiss_action)) = review
                .actions
                .iter()
                .enumerate()
                .find(|(_, a)| a.id == ReviewDecision::Dismiss)
            {
                bar = bar.child(render_action_button(
                    ActionButtonCtx {
                        review,
                        controls,
                        cloud_report_ready,
                        selected_option: None,
                    },
                    dismiss_action,
                    &opts,
                    disabled,
                    idx,
                    cx,
                ));
            }
        } else if review.kind == ReviewKind::BotWorkRequest
            && pending
            && !review.work_options.is_empty()
        {
            for (idx, opt) in review.work_options.iter().enumerate() {
                bar = bar.child(render_work_option_button(
                    opt,
                    review.digest.clone(),
                    &opts,
                    disabled,
                    idx,
                    cx,
                ));
            }
        } else {
            // Optional note button for pending decision cards when note drawer is closed.
            if review.kind == ReviewKind::Decision
                && pending
                && note_draft.is_none()
                && !disabled
                && let Some(anchor) = anchor_str.map(str::to_owned)
            {
                let key = ((opts.session_ix as u64) << 32) | (opts.msg_ix as u64);
                let session_ix = opts.session_ix;
                let digest = review.digest.clone();
                let note_label = t.tr("Add note", "附加备注");
                bar = bar.child(
                    row()
                        .id(("rv-note-open", key))
                        .role(Role::Button)
                        .aria_label(note_label)
                        .h(px(28.0))
                        .px(px(10.0))
                        .rounded(px(6.0))
                        .bg(t.c("bg-subtle"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .cursor_pointer()
                        .text_size(px(t.ui - 0.5))
                        .text_color(t.c("text-secondary"))
                        .hover(|s| s.text_color(t.c("text-primary")))
                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.open_review_note(
                                session_ix,
                                anchor.clone(),
                                digest.clone(),
                                NoteMode::Optional,
                                window,
                                cx,
                            );
                        }))
                        .child(note_label),
                );
            }

            for (idx, action) in review.actions.iter().enumerate() {
                let remote_report_confirm = review.kind == ReviewKind::ProblemReport
                    && action.id == ReviewDecision::Confirm
                    && state.is_remote_workspace();
                let action_disabled = disabled
                    || remote_report_confirm
                    || (bot_target_needs_selection
                        && matches!(action.id, ReviewDecision::Use | ReviewDecision::All));
                bar = bar.child(render_action_button(
                    ActionButtonCtx {
                        review,
                        controls,
                        cloud_report_ready,
                        selected_option: selected_owned.clone(),
                    },
                    action,
                    &opts,
                    action_disabled,
                    idx,
                    cx,
                ));
            }
        }
        card = card.child(bar);
    }

    card
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review_live::genui::GenUiInteraction;

    fn test_theme(zh: bool) -> Theme {
        Theme {
            dark: false,
            zh,
            ui: 13.0,
            prose: 14.0,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    #[test]
    fn html_hint_and_error_copy_reflect_isolated_window_vs_fallback_in_en_and_zh() {
        let html_card = GenUiCard {
            mode: GenUiMode::Html,
            interaction: GenUiInteraction::Blocking,
            subtitle: None,
            tab_groups: Vec::new(),
            info_rows: Vec::new(),
            fields: Vec::new(),
            tables: Vec::new(),
            charts: Vec::new(),
            submit_actions: Vec::new(),
            can_save: false,
            can_promote: true,
            has_artifact: false,
            blocked_reasons: vec!["html_mode_not_executed".into()],
        };

        let en = test_theme(false);
        let zh = test_theme(true);

        let en_open = genui::interaction_hint(&html_card, true, en).expect("en open hint");
        assert!(en_open.contains(if cfg!(windows) {
            "isolated offline card"
        } else {
            "isolated offline window"
        }));
        assert!(en_open.contains("directly"));
        assert!(!en_open.contains("confirm here"));

        let zh_open = genui::interaction_hint(&html_card, true, zh).expect("zh open hint");
        assert!(zh_open.contains(if cfg!(windows) {
            "离线隔离卡片"
        } else {
            "独立离线隔离窗口"
        }));
        assert!(zh_open.contains("直接回传"));
        assert!(!zh_open.contains("由你确认"));

        let en_fallback = genui::interaction_hint(&html_card, false, en).expect("en fallback hint");
        assert!(en_fallback.contains("cannot open an interactive HTML window"));

        let zh_fallback = genui::interaction_hint(&html_card, false, zh).expect("zh fallback hint");
        assert!(zh_fallback.contains("无法打开 HTML 交互窗口"));

        assert!(error_text("html_result_too_large", en).contains("size limits"));
        assert!(error_text("html_result_too_large", zh).contains("大小限制"));
        assert!(error_text("html_result_invalid", en).contains("invalid"));
        assert!(error_text("html_result_invalid", zh).contains("无效"));
        assert!(error_text("unsupported_op", zh).contains("不支持"));
        assert!(error_text("agent_unavailable", en).contains("unavailable"));

        let dec: Review = serde_json::from_value(serde_json::json!({
            "kind": "decision",
            "status": "pending",
            "digest": "a".repeat(64),
            "options": [
                { "id": "opt-a", "letter": "A", "label": "Alpha", "summary": "First" },
                { "id": "opt-cur", "letter": "B", "label": "Current", "summary": "Keep", "current": true }
            ]
        }))
        .expect("decision review");
        assert_eq!(pick_action_label(&dec, Some("opt-a"), en), "Pick A and go");
        assert_eq!(pick_action_label(&dec, Some("opt-a"), zh), "选 A 并继续");
        assert_eq!(
            pick_action_label(&dec, Some("opt-cur"), en),
            "Keep current and go"
        );
        assert_eq!(pick_action_label(&dec, Some("opt-cur"), zh), "沿用当前方案");

        let ssh_exec: Review = serde_json::from_value(serde_json::json!({
            "kind": "ssh_exec",
            "status": "pending",
            "digest": "b".repeat(64),
            "op": "pending_exec",
            "sshExec": {
                "phase": "pending_exec",
                "canCanary": true,
                "defaultCanary": true,
                "canaryAlias": "web-01",
                "targetAliases": ["web-01", "web-02"]
            }
        }))
        .expect("ssh_exec review");
        assert_eq!(
            dynamic_action_label(&ssh_exec, ReviewDecision::Confirm, None, None, None, en),
            "Run canary on web-01"
        );
        assert_eq!(
            dynamic_action_label(&ssh_exec, ReviewDecision::Confirm, None, None, None, zh),
            "先在 web-01 灰度运行"
        );
        let non_canary = CardControls {
            digest: "b".repeat(64),
            ssh_canary: Some(false),
            ..Default::default()
        };
        assert_eq!(
            dynamic_action_label(
                &ssh_exec,
                ReviewDecision::Confirm,
                None,
                Some(&non_canary),
                None,
                en
            ),
            "Run on all 2 hosts"
        );
        let prob_report: Review = serde_json::from_value(serde_json::json!({
            "kind": "problem_report",
            "status": "pending",
            "digest": "d".repeat(64)
        }))
        .expect("problem_report review");
        assert_eq!(
            dynamic_action_label(
                &prob_report,
                ReviewDecision::Confirm,
                None,
                None,
                Some(true),
                en
            ),
            "Send to Kettu"
        );
        assert_eq!(
            dynamic_action_label(
                &prob_report,
                ReviewDecision::Confirm,
                None,
                None,
                Some(true),
                zh
            ),
            "发送给 Kettu"
        );
        assert_eq!(
            dynamic_action_label(
                &prob_report,
                ReviewDecision::Confirm,
                None,
                None,
                Some(false),
                en
            ),
            "Save locally"
        );
        assert_eq!(
            dynamic_action_label(
                &prob_report,
                ReviewDecision::Confirm,
                None,
                None,
                Some(false),
                zh
            ),
            "保存到本地"
        );
        assert_eq!(
            dynamic_action_label(&prob_report, ReviewDecision::Confirm, None, None, None, en),
            "Send or save report"
        );
        assert_eq!(
            dynamic_action_label(&prob_report, ReviewDecision::Skip, None, None, None, en),
            "Don't send"
        );
        assert_eq!(
            dynamic_action_label(&prob_report, ReviewDecision::Skip, None, None, None, zh),
            "暂不发送"
        );
        assert!(error_text("report_save_failed", en).contains(".zip"));
        assert!(error_text("report_save_failed", zh).contains(".zip"));

        let delivery_wait: Review = serde_json::from_value(serde_json::json!({
            "kind": "bot_delivery",
            "status": "pending",
            "digest": "e".repeat(64),
            "op": "choose",
            "botDelivery": { "base": "main", "waits": true }
        }))
        .expect("bot_delivery wait review");
        assert_eq!(
            dynamic_action_label(
                &delivery_wait,
                ReviewDecision::Confirm,
                None,
                None,
                None,
                en
            ),
            "Merge into main"
        );
        assert_eq!(
            dynamic_action_label(
                &delivery_wait,
                ReviewDecision::Confirm,
                None,
                None,
                None,
                zh
            ),
            "合并到 main"
        );
        assert_eq!(
            dynamic_action_label(&delivery_wait, ReviewDecision::Use, None, None, None, en),
            "Push & PR"
        );
        assert_eq!(
            dynamic_action_label(
                &delivery_wait,
                ReviewDecision::Decline,
                None,
                None,
                None,
                zh
            ),
            "丢弃更改"
        );

        let folder_promote: Review = serde_json::from_value(serde_json::json!({
            "kind": "bot_target_access",
            "status": "pending",
            "digest": "f".repeat(64),
            "op": "target_access",
            "botTarget": { "requestedLevel": "full", "canPromoteProject": true }
        }))
        .expect("bot_target_access promote review");
        assert_eq!(
            dynamic_action_label(&folder_promote, ReviewDecision::All, None, None, None, en),
            "Allow folder permanently"
        );
        assert_eq!(
            dynamic_action_label(
                &folder_promote,
                ReviewDecision::Confirm,
                None,
                None,
                None,
                zh
            ),
            "添加为项目并允许"
        );
        assert_eq!(kind_label(ReviewKind::BotReceipt, zh), "派发任务");
        assert_eq!(kind_label(ReviewKind::BotNotice, zh), "外部触发");
        assert_eq!(
            kind_label(ReviewKind::BotHandoffResult, en),
            "Handoff result"
        );
        assert_eq!(kind_label(ReviewKind::BotHandoffResult, zh), "交接结果");
        assert_eq!(format_handoff_duration(450, false), "450ms");
        assert_eq!(format_handoff_duration(12_000, true), "12 秒");
        assert_eq!(format_handoff_duration(125_000, false), "2m 5s");
        assert_eq!(format_handoff_bytes(512), "512 B");
        assert_eq!(format_handoff_bytes(2048), "2.0 KB");
        assert_eq!(format_handoff_bytes(2 * 1024 * 1024), "2.0 MB");
        assert_eq!(
            action_label(
                &serde_json::from_value::<Review>(serde_json::json!({
                    "kind": "file_access",
                    "status": "pending",
                    "digest": "c".repeat(64)
                }))
                .unwrap(),
                ReviewDecision::Use,
                zh
            ),
            "仅允许此文件"
        );
        assert!(error_text("permission_failed", en).contains("not granted"));
        assert!(error_text("permission_failed", zh).contains("权限尚未生效"));
    }
}
