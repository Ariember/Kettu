use gpui::{
    BoxShadow, Context, Div, Entity, FontWeight, InteractiveElement as _, MouseButton,
    ParentElement as _, Role, StatefulInteractiveElement as _, Styled as _, div,
    prelude::FluentBuilder as _, px,
};
use gpui_component::input::{Input, InputState};

use crate::{
    Workbench,
    keys::matches_binding,
    ui::{Theme, col, icon, row},
};

use super::{
    NoteMode, Review, ReviewAction, ReviewActionStyle, ReviewDecision, ReviewDecisionRequest,
    ReviewKind, ReviewOption, ReviewRisk, ReviewStatus, ReviewUnsupported, State,
    genui::{
        self, GenUiButtonVariant, GenUiCard, GenUiDraft, GenUiMode, GenUiSubmitAction,
        GenUiTabScope, active_tab_for, is_submit_action_disabled,
    },
    genui_chart, genui_table,
    html::{self, HtmlCardView, HtmlPendingAction},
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
        | ReviewKind::BotDispatch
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
        ReviewKind::BotDispatch => t.tr("Dispatch", "派发记录"),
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
        ReviewDecision::Keep => t.tr("Don't change", "保持不变"),
        ReviewDecision::Remember => match review.op.as_deref() {
            Some("forget") => t.tr("Forget", "确认遗忘"),
            Some("update") => t.tr("Update", "确认更新"),
            _ => t.tr("Remember", "确认记住"),
        },
        ReviewDecision::Skip => t.tr("Skip", "跳过"),
        ReviewDecision::Confirm => match (review.kind, review.op.as_deref()) {
            (ReviewKind::RoutineChange, Some("delete"))
            | (ReviewKind::BotChange, Some("delete")) => t.tr("Delete", "确认删除"),
            (ReviewKind::RoutineChange, Some("run")) => t.tr("Run now", "立即运行"),
            (ReviewKind::ExtensionChange, Some("install")) => t.tr("Install", "确认安装"),
            (ReviewKind::McpChange, Some("add")) => t.tr("Add server", "添加服务"),
            _ => t.tr("Confirm", "确认"),
        },
        ReviewDecision::Decline => t.tr("Decline", "拒绝"),
        ReviewDecision::Stop => t.tr("Stop rollout", "停止发布"),
        ReviewDecision::Use if review.kind == ReviewKind::ComputerApp => {
            t.tr("Allow for session", "仅本会话允许")
        }
        ReviewDecision::All if review.kind == ReviewKind::ComputerApp => {
            t.tr("Always allow", "始终允许")
        }
        ReviewDecision::Use => t.tr("Allow listed", "允许以上项"),
        ReviewDecision::All => t.tr("Allow all", "始终允许此目录"),
        ReviewDecision::Undo => t.tr("Undo", "撤销"),
        ReviewDecision::Open => t.tr("Open artifact", "打开产物"),
        ReviewDecision::Save => t.tr("Save draft", "保存草稿"),
        ReviewDecision::Submit => t.tr("Submit", "提交"),
        ReviewDecision::Dismiss => t.tr("Dismiss", "关闭"),
    }
}

fn confirm_prompt(
    review: &Review,
    active_genui: Option<&GenUiCard>,
    decision: ReviewDecision,
    option_id: Option<&str>,
    t: Theme,
) -> String {
    match decision {
        ReviewDecision::Pick => {
            if let Some(opt) = option_id.and_then(|id| review.options.iter().find(|o| o.id == id)) {
                if t.zh {
                    format!(
                        "已核对方案差异与未渲染预览提示，再次确认选择 {} · {}？",
                        opt.letter, opt.label
                    )
                } else {
                    format!(
                        "Confirm picking {} · {} after reviewing differences and preview notices?",
                        opt.letter, opt.label
                    )
                }
            } else {
                t.tr(
                    "Confirm picking the selected option?",
                    "再次确认选择当前方案？",
                )
                .to_owned()
            }
        }
        ReviewDecision::None => t
            .tr(
                "Confirm answering that none of these options fit?",
                "再次确认提交“都不选”？",
            )
            .to_owned(),
        ReviewDecision::Use if review.kind == ReviewKind::ComputerApp => t
            .tr(
                "Let the agent read and control this app during this session?",
                "允许智能体在本会话中读取并控制此应用？",
            )
            .to_owned(),
        ReviewDecision::All if review.kind == ReviewKind::ComputerApp => t
            .tr(
                "Always let agents read and control this app without asking?",
                "以后允许智能体读取并控制此应用，无需再次询问？",
            )
            .to_owned(),
        ReviewDecision::All => t
            .tr(
                "Confirm allowing all current and future config in this folder?",
                "再次确认：允许此目录当前及后续所有配置？",
            )
            .to_owned(),
        ReviewDecision::Undo => t
            .tr("Confirm undoing this change?", "再次确认撤销此项更改？")
            .to_owned(),
        ReviewDecision::Confirm if review.op.as_deref() == Some("delete") => t
            .tr(
                "Confirm permanent deletion after reviewing scope above?",
                "已核对上方影响范围，再次确认删除？",
            )
            .to_owned(),
        ReviewDecision::Submit => {
            let label = active_genui
                .and_then(|g| {
                    option_id.and_then(|id| g.submit_actions.iter().find(|a| a.action_id == id))
                })
                .map(|a| a.label.as_str());
            if let Some(lbl) = label {
                if t.zh {
                    format!("请核对下方实际答案，确认提交“{lbl}”并发送给智能体？")
                } else {
                    format!("Confirm submitting \"{lbl}\" with the answers below to the agent?")
                }
            } else {
                t.tr(
                    "Confirm submitting the answers below to the agent?",
                    "请核对下方实际答案，确认提交并发送给智能体？",
                )
                .to_owned()
            }
        }
        ReviewDecision::Remember if review.op.as_deref() == Some("forget") => t
            .tr(
                "Confirm forgetting this memory entry?",
                "已核对上方内容，再次确认遗忘此条记忆？",
            )
            .to_owned(),
        _ => t
            .tr(
                "Reviewed the scope above — confirm applying this action?",
                "已核对上方影响范围，再次确认执行此操作？",
            )
            .to_owned(),
    }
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

fn error_text(code: &str, t: Theme) -> &'static str {
    match code {
        "permission_already_answered" => {
            t.tr("Already answered elsewhere.", "该请求已在别处处理。")
        }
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
            "Returned card data is too large to review completely here and was rejected without sending.",
            "卡片返回的数据过长，无法在此完整展示供核对，已拒绝且未发送。",
        ),
        "html_result_invalid" => t.tr(
            "Returned card data was invalid and was rejected without sending.",
            "卡片返回的数据格式无效，已拒绝且未发送。",
        ),
        _ => t.tr(
            "Request failed. Check connection and retry.",
            "请求失败，请检查连接后重试。",
        ),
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

fn render_option_row(
    option: &ReviewOption,
    selected: bool,
    interactive: bool,
    digest: String,
    opts: &RenderOpts<'_>,
    idx: usize,
    cx: &mut Context<Workbench>,
) -> gpui::Stateful<Div> {
    let t = opts.t;
    let key = ((opts.session_ix as u64) << 32) | ((opts.msg_ix as u64) << 8) | (idx as u64);
    let session_ix = opts.session_ix;
    let anchor = opts.anchor.map(str::to_owned);
    let option_id = option.id.clone();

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
                    if let Some(anchor) = anchor.clone() {
                        this.select_review_option(
                            session_ix,
                            anchor,
                            digest.clone(),
                            option_id.clone(),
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
                .when(!option.preview_note.is_empty(), |d| {
                    d.child(
                        row()
                            .w_full()
                            .min_w_0()
                            .gap(px(4.0))
                            .items_center()
                            .child(icon("InformationCircleIcon", 12.0, t.c("attention")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(t.ui - 1.5))
                                    .text_color(t.c("attention"))
                                    .child(option.preview_note.clone()),
                            ),
                    )
                }),
        )
        .when(selected, |d| {
            d.child(div().flex_none().pt(px(2.0)).child(icon(
                "Tick02Icon",
                14.0,
                t.c("control-on"),
            )))
        })
}

fn render_action_button(
    review: &Review,
    action: &ReviewAction,
    opts: &RenderOpts<'_>,
    selected_option: Option<String>,
    disabled: bool,
    idx: usize,
    cx: &mut Context<Workbench>,
) -> gpui::Stateful<Div> {
    let t = opts.t;
    let label = action_label(review, action.id, t);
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
    let needs_confirm = action.confirm;

    row()
        .id(("rv-act", key))
        .role(Role::Button)
        .aria_label(label)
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
                        this.open_review_note(
                            session_ix,
                            anchor,
                            digest.clone(),
                            NoteMode::Revise,
                            window,
                            cx,
                        );
                        return;
                    }
                    if needs_confirm {
                        this.arm_review_confirm(
                            session_ix,
                            anchor,
                            digest.clone(),
                            decision,
                            selected_option.clone(),
                            cx,
                        );
                    } else {
                        this.send_review_decision(
                            ReviewDecisionRequest {
                                session_ix,
                                msg_ix,
                                anchor,
                                digest: digest.clone(),
                                decision,
                                confirmed: false,
                                option_id: None,
                                note: None,
                                action_id: None,
                                state: None,
                            },
                            cx,
                        );
                    }
                }))
        })
        .when_some(glyph, |d, g| d.child(icon(g, 13.0, fg)))
        .child(label)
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
                        this.arm_genui_submit(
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
        let anchor_live = opts.anchor.map(str::to_owned);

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
            let click_live_anchor = anchor_live.clone();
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
                            click_live_anchor.clone(),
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

fn render_html_kv_field(
    label: String,
    value: String,
    mono_label: bool,
    mono_value: bool,
    narrow: bool,
    opts: &RenderOpts<'_>,
) -> Div {
    let t = opts.t;
    let is_empty = value.is_empty();
    let shown_value = if is_empty {
        t.tr("(empty)", "（空）").to_owned()
    } else {
        value
    };
    let label_el = div()
        .min_w_0()
        .text_size(px(t.ui - 1.0))
        .text_color(t.c("thread-muted"))
        .when(mono_label, |d| d.font_family(opts.code_family))
        .child(label);
    let value_el = div()
        .min_w_0()
        .text_size(px(t.ui - 1.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if is_empty {
            t.c("thread-muted")
        } else {
            t.c("text-primary")
        })
        .when(mono_value && !is_empty, |d| d.font_family(opts.code_family))
        .child(shown_value);
    if narrow {
        col()
            .w_full()
            .min_w_0()
            .gap(px(2.0))
            .child(label_el)
            .child(value_el)
    } else {
        row()
            .w_full()
            .min_w_0()
            .gap(px(8.0))
            .items_start()
            .child(label_el.w(px(128.0)).flex_none())
            .child(value_el.flex_1())
    }
}

fn render_html_kv_section(
    heading: &'static str,
    rows: &[(String, String)],
    empty_text: &'static str,
    narrow: bool,
    opts: &RenderOpts<'_>,
) -> Div {
    let t = opts.t;
    let mut section = col().w_full().min_w_0().gap(px(4.0)).child(
        div()
            .text_size(px(11.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(t.c("thread-muted"))
            .child(heading),
    );
    if rows.is_empty() {
        section = section.child(
            div()
                .min_w_0()
                .text_size(px(t.ui - 1.0))
                .text_color(t.c("thread-muted"))
                .child(empty_text),
        );
    } else {
        for (k, v) in rows {
            section = section.child(render_html_kv_field(
                k.clone(),
                v.clone(),
                true,
                true,
                narrow,
                opts,
            ));
        }
    }
    section
}

fn render_html_confirm_box(
    action: &HtmlPendingAction,
    anchor: String,
    digest: String,
    narrow: bool,
    opts: &RenderOpts<'_>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = opts.t;
    let key = ((opts.session_ix as u64) << 32) | (opts.msg_ix as u64);
    let session_ix = opts.session_ix;
    let (headline, subtitle, confirm_label) = match action {
        HtmlPendingAction::Save { .. } => (
            t.tr(
                "Confirm saving interactive card draft?",
                "确认保存交互卡片草稿？",
            ),
            t.tr(
                "Returned by the isolated card window — nothing is saved until you confirm below.",
                "来自独立隔离卡片窗口 — 在你点击下方确认前不会保存任何内容。",
            ),
            t.tr("Confirm save", "确认保存"),
        ),
        HtmlPendingAction::Submit(_) => (
            t.tr(
                "Confirm submitting interactive card result to the agent?",
                "确认将交互卡片结果提交给智能体？",
            ),
            t.tr(
                "Untrusted card output — review every action, state, and payload field below before sending.",
                "不可信卡片输出 — 发送给智能体前请完整核对下方动作、状态与载荷数据。",
            ),
            t.tr("Confirm submit", "确认提交"),
        ),
        HtmlPendingAction::Dismiss => (
            t.tr(
                "Confirm dismissing this interactive card?",
                "确认关闭并结束此交互卡片？",
            ),
            t.tr(
                "Returned by the isolated card window — confirming will end this card without submitting data.",
                "来自独立隔离卡片窗口 — 确认后将结束此卡片且不提交数据。",
            ),
            t.tr("Confirm dismiss", "确认关闭"),
        ),
    };
    let cancel_label = t.tr("Cancel", "取消");

    let mut details = col()
        .w_full()
        .min_w_0()
        .rounded(px(6.0))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .px(px(9.0))
        .py(px(8.0))
        .gap(px(6.0));

    match action {
        HtmlPendingAction::Dismiss => {
            details = details.child(
                div()
                    .min_w_0()
                    .text_size(px(t.ui - 1.0))
                    .text_color(t.c("text-secondary"))
                    .child(t.tr(
                        "No state or payload will be submitted. The card will be marked dismissed.",
                        "不会提交任何状态或载荷数据，卡片将标记为已关闭。",
                    )),
            );
        }
        HtmlPendingAction::Save { state_rows, .. } => {
            details = details.child(render_html_kv_section(
                t.tr("State to save", "待保存状态 (state)"),
                state_rows,
                t.tr("Empty state object ({})", "空状态对象 ({})"),
                narrow,
                opts,
            ));
        }
        HtmlPendingAction::Submit(submit) => {
            details = details.child(render_html_kv_field(
                t.tr("Action", "动作 ID").to_owned(),
                submit.action.clone(),
                false,
                true,
                narrow,
                opts,
            ));
            if let Some(lbl) = &submit.label {
                details = details.child(render_html_kv_field(
                    t.tr("Label", "动作名称").to_owned(),
                    lbl.clone(),
                    false,
                    false,
                    narrow,
                    opts,
                ));
            }
            if let Some(sum) = &submit.summary {
                details = details.child(render_html_kv_field(
                    t.tr("Summary", "摘要").to_owned(),
                    sum.clone(),
                    false,
                    false,
                    narrow,
                    opts,
                ));
            }
            details = details.child(render_html_kv_section(
                t.tr("State", "状态数据 (state)"),
                &submit.state_rows,
                t.tr("Empty state object ({})", "空状态对象 ({})"),
                narrow,
                opts,
            ));
            if submit.payload.is_some() {
                details = details.child(render_html_kv_section(
                    t.tr("Payload", "附加载荷 (payload)"),
                    &submit.payload_rows,
                    t.tr("Empty payload object ({})", "空载荷对象 ({})"),
                    narrow,
                    opts,
                ));
            }
        }
    }

    col()
        .w_full()
        .min_w_0()
        .gap(px(8.0))
        .px(px(10.0))
        .py(px(9.0))
        .rounded(px(7.0))
        .bg(t.c("bg-subtle"))
        .border_1()
        .border_color(t.c("attention").opacity(0.55))
        .child(
            row()
                .w_full()
                .min_w_0()
                .gap(px(6.0))
                .items_start()
                .child(
                    div()
                        .pt(px(2.0))
                        .child(icon("Shield01Icon", 14.0, t.c("attention"))),
                )
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.0))
                        .child(
                            div()
                                .min_w_0()
                                .text_size(px(t.ui - 0.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-primary"))
                                .child(headline),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .text_size(px(t.ui - 1.5))
                                .text_color(t.c("thread-muted"))
                                .child(subtitle),
                        ),
                ),
        )
        .child(details)
        .child(
            row()
                .w_full()
                .flex_wrap()
                .justify_end()
                .gap(px(8.0))
                .child(
                    row()
                        .id(("rv-g-html-cancel", key))
                        .role(Role::Button)
                        .aria_label(cancel_label)
                        .h(px(28.0))
                        .px(px(10.0))
                        .rounded(px(6.0))
                        .bg(t.c("bg-surface"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .cursor_pointer()
                        .text_size(px(t.ui - 0.5))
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
                        .child(cancel_label),
                )
                .child(
                    row()
                        .id(("rv-g-html-confirm", key))
                        .role(Role::Button)
                        .aria_label(confirm_label)
                        .gap(px(5.0))
                        .h(px(28.0))
                        .px(px(12.0))
                        .rounded(px(6.0))
                        .bg(t.c("control-on"))
                        .cursor_pointer()
                        .text_size(px(t.ui - 0.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("primary-foreground"))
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
                            this.confirm_html_genui(session_ix, anchor.clone(), digest.clone(), cx);
                        }))
                        .child(icon("Tick02Icon", 13.0, t.c("primary-foreground")))
                        .child(confirm_label),
                ),
        )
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
    let in_flight =
        anchor_str.is_some_and(|a| state.is_in_flight(opts.session_ix, a, &review.digest));
    let armed = anchor_str.and_then(|a| state.armed_for(opts.session_ix, a, &review.digest));
    let card_error = anchor_str.and_then(|a| state.error_for(opts.session_ix, a, &review.digest));
    let awaiting = anchor_str.and_then(|a| state.awaiting_for(opts.session_ix, a, &review.digest));
    let selected_option =
        anchor_str.and_then(|a| state.selected_option_for(opts.session_ix, a, &review.digest));
    let note_draft = anchor_str.and_then(|a| state.note_for(opts.session_ix, a, &review.digest));
    let genui_draft =
        anchor_str.and_then(|a| state.genui_draft_for(opts.session_ix, a, &review.digest));
    let active_genui = anchor_str
        .and_then(|a| state.genui_preview_for(opts.session_ix, a, &review.digest))
        .or(review.genui.as_ref());
    let html_openable = active_genui.is_some_and(|g| {
        html::is_html_card_openable_for(
            review,
            g,
            html::supports_html_window_platform(),
            opts.live_ready,
            state.is_remote_workspace(),
            anchor_str.is_some(),
        )
    });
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
                    t.tr(
                        "HTML micro-app (isolated offline window)",
                        "HTML 微应用（独立离线隔离窗口）",
                    )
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
                        d.child(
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
                    }),
            );
        }
        let show_in_tab_actions = genui.blocked_reasons.is_empty()
            && review
                .actions
                .iter()
                .any(|a| a.id == ReviewDecision::Submit)
            && !in_flight
            && awaiting.is_none()
            && armed.is_none();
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

    // Expandable decision options section
    if !review.options.is_empty() {
        let toggle_key = ((opts.session_ix as u64) << 32) | (opts.msg_ix as u64);
        let toggle_anchor = anchor_str.map(str::to_owned);
        let session_ix = opts.session_ix;
        let opt_header = if options_expanded {
            if t.zh {
                format!("收起 {} 个候选方案", review.options.len())
            } else {
                format!("Hide {} options", review.options.len())
            }
        } else if t.zh {
            format!("展开 {} 个候选方案", review.options.len())
        } else {
            format!("Show {} options", review.options.len())
        };

        let mut opt_section = col().w_full().min_w_0().gap(px(6.0));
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
            let can_select = pending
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
            for (idx, option) in review.options.iter().enumerate() {
                let is_sel = selected_option == Some(option.id.as_str());
                opt_box = opt_box.child(render_option_row(
                    option,
                    is_sel,
                    can_select,
                    review.digest.clone(),
                    &opts,
                    idx,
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
        let field_label = if is_revise {
            t.tr("Revision feedback (required)", "修改要求（必填）")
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
        let retry_needs_confirm = review
            .actions
            .iter()
            .find(|a| a.id == retry_decision)
            .is_some_and(|a| a.confirm);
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
                                    this.open_review_note(
                                        session_ix,
                                        anchor,
                                        retry_digest.clone(),
                                        NoteMode::Revise,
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
                                if retry_needs_confirm {
                                    this.arm_review_confirm(
                                        session_ix,
                                        anchor,
                                        retry_digest.clone(),
                                        retry_decision,
                                        retry_option.clone(),
                                        cx,
                                    );
                                } else {
                                    this.send_review_decision(
                                        ReviewDecisionRequest {
                                            session_ix,
                                            msg_ix,
                                            anchor,
                                            digest: retry_digest.clone(),
                                            decision: retry_decision,
                                            confirmed: false,
                                            option_id: None,
                                            note: None,
                                            action_id: None,
                                            state: None,
                                        },
                                        cx,
                                    );
                                }
                            }))
                            .child(icon("RefreshIcon", 12.0, t.c("text-secondary")))
                            .child(retry_label),
                    )
                }),
        );
    }

    // Footer: loading, awaiting host sync, HTML window lifecycle / confirmation, 2-step confirmation bar, or action buttons
    if in_flight || matches!(html_view, Some(HtmlCardView::Answering(_))) {
        let busy_text = if matches!(html_view, Some(HtmlCardView::Answering(_))) {
            t.tr("Submitting confirmed result…", "正在提交已确认结果…")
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
        let status_label = if is_open {
            t.tr(
                "Isolated interactive window is open — complete or cancel there, then confirm here.",
                "独立交互窗口已打开 — 请在窗口中操作后回到此处确认或取消。",
            )
        } else {
            t.tr(
                "Opening isolated interactive window…",
                "正在打开独立交互窗口…",
            )
        };
        let abort_label = if is_open {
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
    } else if let Some(HtmlCardView::Confirming(action)) = html_view
        && let Some(anchor) = anchor_str.map(str::to_owned)
        && opts.live_ready
        && html_openable
    {
        card = card.child(render_html_confirm_box(
            action,
            anchor,
            review.digest.clone(),
            narrow,
            &opts,
            cx,
        ));
    } else if let Some(armed_confirm) = armed
        && let Some(anchor) = anchor_str.map(str::to_owned)
        && opts.live_ready
    {
        let key = ((opts.session_ix as u64) << 32) | (opts.msg_ix as u64);
        let session_ix = opts.session_ix;
        let msg_ix = opts.msg_ix;
        let cancel_anchor = anchor.clone();
        let confirm_digest = review.digest.clone();
        let armed_decision = armed_confirm.decision;
        let armed_option = armed_confirm.option_id.clone();
        let is_danger = review
            .actions
            .iter()
            .find(|a| a.id == armed_decision)
            .is_some_and(|a| a.style == ReviewActionStyle::Danger)
            || (armed_decision == ReviewDecision::Submit
                && active_genui.is_some_and(|g| {
                    armed_option.as_deref().is_some_and(|id| {
                        g.submit_actions
                            .iter()
                            .any(|a| a.action_id == id && a.variant == GenUiButtonVariant::Danger)
                    })
                }))
            || review.risk == ReviewRisk::High;
        let cancel_label = t.tr("Cancel", "取消");
        let ok_label: String = if armed_decision == ReviewDecision::Submit {
            active_genui
                .and_then(|g| {
                    armed_option
                        .as_deref()
                        .and_then(|id| g.submit_actions.iter().find(|a| a.action_id == id))
                })
                .map(|a| a.label.clone())
                .unwrap_or_else(|| action_label(review, armed_decision, t).to_owned())
        } else {
            action_label(review, armed_decision, t).to_owned()
        };

        let mut confirm_box = col()
            .w_full()
            .min_w_0()
            .gap(px(8.0))
            .px(px(10.0))
            .py(px(8.0))
            .rounded(px(7.0))
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(if is_danger {
                t.c("danger").opacity(0.45)
            } else {
                t.c("attention").opacity(0.45)
            })
            .child(
                div()
                    .min_w_0()
                    .text_size(px(t.ui - 0.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-primary"))
                    .child(confirm_prompt(
                        review,
                        active_genui,
                        armed_decision,
                        armed_option.as_deref(),
                        t,
                    )),
            );

        if armed_decision == ReviewDecision::Submit {
            let mut ans_box = col()
                .w_full()
                .min_w_0()
                .rounded(px(6.0))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .px(px(9.0))
                .py(px(7.0))
                .gap(px(4.0));
            if armed_confirm.genui_answers.is_empty() {
                ans_box = ans_box.child(
                    div()
                        .text_size(px(t.ui - 1.0))
                        .text_color(t.c("thread-muted"))
                        .child(t.tr(
                            "No form values attached — only this action will be sent.",
                            "无附带表单字段 — 仅发送此操作。",
                        )),
                );
            } else {
                for (lbl, val) in &armed_confirm.genui_answers {
                    ans_box = ans_box.child(
                        row()
                            .w_full()
                            .min_w_0()
                            .gap(px(8.0))
                            .items_start()
                            .child(
                                div()
                                    .w(px(if narrow { 92.0 } else { 124.0 }))
                                    .flex_none()
                                    .text_size(px(t.ui - 1.0))
                                    .text_color(t.c("thread-muted"))
                                    .child(lbl.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(t.ui - 1.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(val.clone()),
                            ),
                    );
                }
            }
            confirm_box = confirm_box.child(ans_box);
        }

        card = card.child(
            confirm_box.child(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_end()
                    .gap(px(8.0))
                    .child(
                        row()
                            .id(("rv-cancel", key))
                            .role(Role::Button)
                            .aria_label(cancel_label)
                            .h(px(28.0))
                            .px(px(10.0))
                            .rounded(px(6.0))
                            .bg(t.c("bg-surface"))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .cursor_pointer()
                            .text_size(px(t.ui - 0.5))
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
                                this.cancel_review_confirm(session_ix, &cancel_anchor, cx);
                            }))
                            .child(cancel_label),
                    )
                    .child(
                        row()
                            .id(("rv-confirm", key))
                            .role(Role::Button)
                            .aria_label(ok_label.clone())
                            .gap(px(5.0))
                            .h(px(28.0))
                            .px(px(12.0))
                            .rounded(px(6.0))
                            .bg(if is_danger {
                                t.c("danger")
                            } else {
                                t.c("control-on")
                            })
                            .cursor_pointer()
                            .text_size(px(t.ui - 0.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("primary-foreground"))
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
                                if armed_decision == ReviewDecision::Submit {
                                    if let Some(action_id) = armed_option.clone() {
                                        this.confirm_genui_submit(
                                            session_ix,
                                            msg_ix,
                                            anchor.clone(),
                                            confirm_digest.clone(),
                                            action_id,
                                            cx,
                                        );
                                    }
                                    return;
                                }
                                let note = if matches!(
                                    armed_decision,
                                    ReviewDecision::Pick | ReviewDecision::None
                                ) {
                                    let Some(note) = this.read_optional_review_note(
                                        session_ix,
                                        &anchor,
                                        &confirm_digest,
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
                                        anchor: anchor.clone(),
                                        digest: confirm_digest.clone(),
                                        decision: armed_decision,
                                        confirmed: true,
                                        option_id: armed_option.clone(),
                                        note,
                                        action_id: None,
                                        state: None,
                                    },
                                    cx,
                                );
                            }))
                            .child(icon("Tick02Icon", 13.0, t.c("primary-foreground")))
                            .child(ok_label),
                    ),
            ),
        );
    } else if !review.actions.is_empty() || html_openable {
        let disabled = !opts.live_ready || anchor_str.is_none() || !opts.focused;
        let selected_owned = selected_option.map(str::to_owned);
        let mut bar = row().w_full().flex_wrap().justify_end().gap(px(8.0));

        if review.kind == ReviewKind::Genui
            && let Some(genui) = active_genui
        {
            if html_openable {
                let key = ((opts.session_ix as u64) << 32) | (opts.msg_ix as u64);
                let session_ix = opts.session_ix;
                let msg_ix = opts.msg_ix;
                let open_anchor = anchor_str.map(str::to_owned);
                let open_digest = review.digest.clone();
                let open_label = t.tr("Open interactive card", "打开交互卡片");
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
                        .bg(t.c("control-on"))
                        .border_1()
                        .border_color(t.c("control-on"))
                        .text_size(px(t.ui - 0.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("primary-foreground"))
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
                        .child(icon("ArrowUpRight01Icon", 13.0, t.c("primary-foreground")))
                        .child(open_label),
                );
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
                    review,
                    dismiss_action,
                    &opts,
                    None,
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
                bar = bar.child(render_action_button(
                    review,
                    action,
                    &opts,
                    selected_owned.clone(),
                    disabled,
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
            blocked_reasons: vec!["html_mode_not_executed".into()],
        };

        let en = test_theme(false);
        let zh = test_theme(true);

        let en_open = genui::interaction_hint(&html_card, true, en).expect("en open hint");
        assert!(en_open.contains("isolated offline window"));
        assert!(!en_open.contains("disabled"));

        let zh_open = genui::interaction_hint(&html_card, true, zh).expect("zh open hint");
        assert!(zh_open.contains("独立离线隔离窗口"));
        assert!(!zh_open.contains("已禁用"));

        let en_fallback = genui::interaction_hint(&html_card, false, en).expect("en fallback hint");
        assert!(en_fallback.contains("disabled"));

        let zh_fallback = genui::interaction_hint(&html_card, false, zh).expect("zh fallback hint");
        assert!(zh_fallback.contains("已禁用"));

        assert!(error_text("html_result_too_large", en).contains("too large"));
        assert!(error_text("html_result_too_large", zh).contains("过长"));
        assert!(error_text("html_result_invalid", en).contains("invalid"));
        assert!(error_text("html_result_invalid", zh).contains("无效"));
        assert!(error_text("unsupported_op", zh).contains("不支持"));
        assert!(error_text("agent_unavailable", en).contains("unavailable"));
    }
}
