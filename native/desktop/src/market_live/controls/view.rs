//! GPUI rendering for installed plugin controls: recovery banners, update lifecycle &
//! consent review, settings form (all 15 upstream field types including native path
//! picker, shortcut recorder, GPUI color picker, calendar date picker, model & agent
//! pickers), guardrails, tool agents, listeners, bundled program status, background
//! schedules, runtime & activity logs, plugin project-add confirmations with 1s live
//! countdown, and project config authorizations.
use std::collections::BTreeMap;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, ClipboardItem, Context, Div, FontWeight, KeyDownEvent,
    SharedString, Window, div, prelude::*, px, rgb,
};
use gpui_component::color_picker::ColorPicker;
use serde_json::{Value, json};

use super::{
    ControlActivityEntry, ControlGuardrails, ControlHeldUpdate, ControlProgramStatus,
    ControlProjectAddAsk, ControlSetting, ControlToolAgents, ControlsSnapshot, LogLevelFilter,
    LogSourceFilter, MutationKind, days_in_month, format_bytes_short, format_countdown,
    format_log_time, format_ymd, latest_error_summary, parse_ymd, shift_month, weekday_sunday0,
    ymd_from_unix_ms,
};
use crate::{
    Workbench,
    catalog::widgets::{
        BtnSize, BtnVariant, PillTone, button_base, card_surface, kettu_input, kettu_textarea,
        status_pill, text_medium, toggle_switch,
    },
    market_live::{market_error_label, now_unix_ms},
    settings::{combo_to_caps, controls::kbd_combo},
    ui::{Theme, agents::agent_mark, col, icon, row},
};

const COLOR_SWATCHES: [u32; 6] = [0xfa5615, 0x3b82f6, 0x10b981, 0x7c3aed, 0xf59e0b, 0xe11d48];

fn section_heading(title: impl Into<SharedString>, count: Option<usize>, t: Theme) -> Div {
    let label: SharedString = title.into();
    let weight = text_medium(&label);
    row()
        .gap(px(6.))
        .child(
            div()
                .text_size(px(14.5))
                .font_weight(weight)
                .text_color(t.c("shell-ink"))
                .child(label),
        )
        .when_some(count, |el, n| {
            el.child(
                div()
                    .text_size(px(12.))
                    .text_color(t.c("shell-faint"))
                    .child(n.to_string()),
            )
        })
}

fn widest_mode_label(mode: &str, t: Theme) -> &'static str {
    match mode {
        "default" => t.tr("Follow default", "跟随默认模式"),
        "default-to-auto" => t.tr("Default (up to Auto)", "默认（最高自动）"),
        "ask" => t.tr("Ask", "每次询问"),
        "accept-edits" => t.tr("Accept edits", "自动接受编辑"),
        "auto" => t.tr("Auto", "自动执行"),
        "full-access" => t.tr("Full access", "完全访问"),
        _ => t.tr("Default", "默认"),
    }
}

fn activity_kind_label(kind: &str, t: Theme) -> &'static str {
    match kind {
        "network" => t.tr("Network requests", "网络请求"),
        "listen" => t.tr("Incoming listener calls", "监听收到的请求"),
        "command" => t.tr("Commands started", "启动的程序"),
        "file-read" => t.tr("Files read", "读取的文件"),
        "file-write" => t.tr("Files written", "写入的文件"),
        "git" => t.tr("Git operations", "Git 操作"),
        "session" => t.tr("Sessions", "会话操作"),
        "approval" => t.tr("Approval decisions", "审批处理"),
        "tool" => t.tr("Tools used", "调用的工具"),
        "model" => t.tr("Model calls", "模型调用"),
        "setting" => t.tr("Settings changed", "修改的设置"),
        "plugin" => t.tr("Plugins called", "调用的插件"),
        "called" => t.tr("Called by plugins", "被其他插件调用"),
        "system" => t.tr("System actions", "系统操作"),
        _ => t.tr("Activity", "活动"),
    }
}

fn program_state_pill(state: &str, t: Theme) -> (&'static str, PillTone) {
    match state {
        "running" => (t.tr("Running", "运行中"), PillTone::Ok),
        "starting" => (t.tr("Starting", "启动中"), PillTone::Warn),
        "down" => (t.tr("Stopped unexpectedly", "异常停止"), PillTone::Bad),
        "failed" => (t.tr("Failed to start", "启动失败"), PillTone::Bad),
        _ => (t.tr("Stopped", "已停止"), PillTone::Neutral),
    }
}

fn where_kind_label(kind: &str, t: Theme) -> &'static str {
    match kind {
        "pane" => t.tr("Side panel", "侧边面板"),
        "mention" => t.tr("@ menu", "@ 菜单"),
        "links" => t.tr("Replies", "回复链接"),
        "action" => t.tr("Search", "搜索操作"),
        "botChannel" => t.tr("Bots", "Bots 频道"),
        "syncBackend" => t.tr("Cloud sync", "云同步"),
        "quotaSource" => t.tr("Plan quota", "套餐额度"),
        "memoryBackend" => t.tr("Memory", "记忆后端"),
        _ => t.tr("Surface", "入口"),
    }
}

fn format_interval_ms(ms: Option<u64>, t: Theme) -> String {
    let Some(ms) = ms else {
        return t.tr("One-time wake", "单次唤醒").to_owned();
    };
    let mins = ms / 60_000;
    if mins >= 60 && mins.is_multiple_of(60) {
        let hrs = mins / 60;
        if t.zh {
            format!("每 {hrs} 小时")
        } else if hrs == 1 {
            "Every hour".to_owned()
        } else {
            format!("Every {hrs} hours")
        }
    } else if t.zh {
        format!("每 {mins} 分钟")
    } else if mins == 1 {
        "Every minute".to_owned()
    } else {
        format!("Every {mins} minutes")
    }
}

fn format_month_heading(year: i32, month: u32, t: Theme) -> String {
    if t.zh {
        format!("{year} 年 {month} 月")
    } else {
        let name = match month {
            1 => "Jan",
            2 => "Feb",
            3 => "Mar",
            4 => "Apr",
            5 => "May",
            6 => "Jun",
            7 => "Jul",
            8 => "Aug",
            9 => "Sep",
            10 => "Oct",
            11 => "Nov",
            12 => "Dec",
            _ => "",
        };
        format!("{name} {year}")
    }
}

fn format_model_choice_label(snap: &ControlsSnapshot, val: &Value, t: Theme) -> (String, bool) {
    let Some(obj) = val.as_object() else {
        return (t.tr("Not set", "未设置").to_owned(), true);
    };
    let model_id = obj.get("model").and_then(Value::as_str).unwrap_or("");
    if model_id.is_empty() {
        return (t.tr("Not set", "未设置").to_owned(), true);
    }
    if let Some(pid) = obj.get("provider").and_then(Value::as_str) {
        let provider = snap.model_providers.iter().find(|p| p.id == pid);
        let p_name = provider.map_or(pid, |p| p.name.as_str());
        let m_name = provider
            .and_then(|p| p.models.iter().find(|m| m.id == model_id))
            .map_or(model_id, |m| m.name.as_str());
        return (format!("{p_name} · {m_name}"), false);
    }
    if let Some(aid) = obj.get("agent").and_then(Value::as_str) {
        let agent = snap.agent_models.iter().find(|a| a.agent_id == aid);
        let a_name = agent
            .map(|a| a.name.as_str())
            .or_else(|| {
                snap.available_agents
                    .iter()
                    .find(|a| a.id == aid)
                    .map(|a| a.name.as_str())
            })
            .unwrap_or(aid);
        let m_name = agent
            .and_then(|a| a.models.iter().find(|m| m.id == model_id))
            .map_or(model_id, |m| m.name.as_str());
        return (format!("{a_name} · {m_name}"), false);
    }
    (t.tr("Not set", "未设置").to_owned(), true)
}

impl Workbench {
    pub(super) fn render_market_controls_view(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;

        let Some(snap) = self.live_market.controls.snapshot.clone() else {
            return self.render_controls_empty_or_loading(cx).into_any_element();
        };

        let mut root = col().w_full().gap(px(16.));

        // 1. Recall warning banner (if recalled).
        if snap.recall.is_some() {
            root = root.child(self.render_controls_recall_banner(&snap, cx));
        }

        // Plugin script status line (when healthy and status text is set).
        if snap.state != "error"
            && let Some(status_text) = &snap.status
        {
            root = root.child(
                row()
                    .w_full()
                    .gap(px(6.))
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(t.c("bg-subtle"))
                    .child(icon("Tick02Icon", 13., t.c("success")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-ink"))
                            .child(status_text.clone()),
                    ),
            );
        }

        // 2. Crash recovery banner (if script disabled after crashes).
        if snap.state == "error" {
            root = root.child(self.render_controls_crash_banner(&snap, cx));
        }

        // 3. Bundled program down/failed banner.
        if let Some(prog) = &snap.program
            && prog.can_start_again
        {
            root = root.child(self.render_controls_program_down_banner(&snap, prog, cx));
        }

        // 4. Pending plugin `projects.add` confirmation cards (live 1s countdown).
        if !snap.project_adds.is_empty() {
            root = root.child(self.render_controls_project_adds_section(
                &snap.plugin_id,
                &snap.project_adds,
                cx,
            ));
        }

        // 5. Lifecycle & updates bar + held / available / skipped update banners.
        root = root.child(self.render_controls_lifecycle_and_updates(&snap, cx));

        // 6. Settings form (all declared visible settings, grouped by section).
        if !snap.settings.is_empty() {
            root = root.child(self.render_controls_settings_section(&snap, cx));
        }

        // 7. Runtime guardrails (`plugins.setControls`).
        if let Some(guardrails) = &snap.guardrails {
            root = root.child(self.render_controls_guardrails_section(guardrails, cx));
        }

        // 8. Tool agents picker (`plugins.setToolAgents`).
        if snap.has_tools {
            root = root.child(self.render_controls_tool_agents_section(&snap, cx));
        }

        // 9. Listeners & LAN toggle (`plugins.setListenLan`).
        if snap.has_listeners {
            root = root.child(self.render_controls_listeners_section(&snap, cx));
        }

        // 10. Bundled native program status section.
        if let Some(prog) = &snap.program {
            root = root.child(self.render_controls_program_section(&snap, prog, cx));
        }

        // 11. Background schedules & global shortcuts.
        if snap.background.is_some() {
            root = root.child(self.render_controls_background_section(&snap));
        }

        // 12. Where it shows up & runnable Search actions (plugin views handled separately).
        if !snap.where_rows.is_empty() || !snap.actions.is_empty() {
            root = root.child(self.render_controls_where_and_actions_section(&snap, cx));
        }

        // 13. Plugin dependencies & provided functions.
        if !snap.requires.is_empty() || !snap.provides.is_empty() {
            root = root.child(self.render_controls_needs_section(&snap, cx));
        }

        // 14. Runtime / program logs & diagnostics.
        if snap.has_script {
            root = root.child(self.render_controls_logs_section(&snap, cx));
        }

        // 15. Activity ("What it did").
        if snap.activity_supported && (snap.has_script || !snap.activity.is_empty()) {
            root = root.child(self.render_controls_activity_section(&snap, cx));
        }

        // 16. Project config authorizations (`projectConfig.consents`).
        if snap.can_request_projects || !snap.project_consents.is_empty() {
            root = root.child(self.render_controls_project_consents_section(&snap, cx));
        }

        // 17. Manifest warnings footer (if any).
        if !snap.warnings.is_empty() {
            let joined = snap
                .warnings
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join("; ");
            root = root.child(
                div()
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(t.c("shell-faint"))
                    .child(if t.zh {
                        format!("已略过：{joined}")
                    } else {
                        format!("Left out: {joined}")
                    }),
            );
        }

        root.into_any_element()
    }

    fn render_controls_empty_or_loading(&self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        if let Some(code) = &self.live_market.controls.load_error {
            let pid = self.live_market.controls.plugin_id.clone();
            return row()
                .w_full()
                .justify_between()
                .flex_wrap()
                .gap(px(10.))
                .px(px(14.))
                .py(px(12.))
                .rounded(px(10.))
                .bg(t.c("settings-warn-bg"))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(12.5))
                        .text_color(t.c("settings-warn-ink"))
                        .child(market_error_label(code, t)),
                )
                .when_some(pid, |el, plugin_id| {
                    el.child(
                        button_base(
                            "controls-retry-load",
                            t.tr("Retry", "重试"),
                            Some("RefreshIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.refresh_market_controls_all(plugin_id.clone(), cx);
                        })),
                    )
                });
        }

        if self.live_market.controls.is_loading() {
            return row()
                .w_full()
                .gap(px(8.))
                .px(px(14.))
                .py(px(12.))
                .rounded(px(10.))
                .bg(t.c("bg-subtle"))
                .child(icon("RefreshIcon", 14., t.c("shell-muted")))
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr("Loading plugin controls…", "正在加载插件控制项…")),
                );
        }

        col().w_full()
    }

    /// Renders an above-the-fold recall confirmation card directly below the plugin detail
    /// hero when the user clicks the top enable switch on a recalled plugin (upstream
    /// `TurnOnRecalledDialog` parity).
    pub(crate) fn render_controls_top_recall_confirm(
        &self,
        plugin_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let state = &self.live_market.controls;
        if state.plugin_id.as_deref() != Some(plugin_id) || !state.recall_confirm_open {
            return None;
        }
        let t = self.theme;
        let busy = state.is_mutating();
        let loading = state.is_loading();
        let snap = state.snapshot.as_ref().filter(|s| s.plugin_id == plugin_id);
        let recall = snap.and_then(|s| s.recall.as_ref()).filter(|r| r.stopped);

        let mut card = col()
            .w_full()
            .p(px(14.))
            .gap(px(8.))
            .rounded(px(10.))
            .bg(t.c("tone-red-fill"))
            .border_1()
            .border_color(t.c("tone-red-edge"))
            .child(
                row()
                    .gap(px(8.))
                    .child(icon("Alert02Icon", 15., t.c("tone-red")))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("tone-red"))
                            .child(t.tr("Turn on recalled plugin?", "仍要启用已召回插件？")),
                    ),
            );

        if let Some(recall) = recall {
            let pid = plugin_id.to_owned();
            let recall_id = recall.id.clone();
            card = card.child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(18.))
                    .text_color(t.c("shell-ink"))
                    .child(recall.reason.clone()),
            );
            if let Some(advice) = &recall.advice {
                card = card.child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(t.c("shell-muted"))
                        .child(advice.clone()),
                );
            }
            card = card.child(
                row()
                    .flex_wrap()
                    .gap(px(8.))
                    .pt(px(4.))
                    .child(
                        button_base(
                            "controls-top-recall-cancel",
                            t.tr("Cancel", "取消"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.controls.recall_confirm_open = false;
                            cx.notify();
                        })),
                    )
                    .child(
                        button_base(
                            "controls-top-recall-confirm",
                            if busy {
                                t.tr("Enabling…", "启用中…")
                            } else {
                                t.tr("Turn on despite recall", "知晓风险并启用")
                            },
                            None,
                            BtnVariant::Danger,
                            BtnSize::Sm,
                            t,
                        )
                        .when(busy, |b| b.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.live_market.controls.is_mutating() {
                                this.send_controls_mutation(
                                    MutationKind::SetEnabled,
                                    json!({
                                        "action": "controls.setEnabled",
                                        "pluginId": pid,
                                        "enabled": true,
                                        "acceptRecall": recall_id,
                                    }),
                                    cx,
                                );
                            }
                        })),
                    ),
            );
        } else if loading || (snap.is_none() && state.load_error.is_none()) {
            card = card
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr("Loading recall notice…", "正在加载安全召回说明…")),
                )
                .child(
                    row().pt(px(2.)).child(
                        button_base(
                            "controls-top-recall-cancel-loading",
                            t.tr("Cancel", "取消"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.controls.recall_confirm_open = false;
                            cx.notify();
                        })),
                    ),
                );
        } else {
            let pid = plugin_id.to_owned();
            let err_msg = state.load_error.as_deref().map_or_else(
                || {
                    t.tr(
                        "Recall details are unavailable. Reload plugin controls to continue.",
                        "未能获取召回详情，请重试加载插件控制信息。",
                    )
                    .to_owned()
                },
                |code| market_error_label(code, t).to_owned(),
            );
            card = card
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.c("shell-ink"))
                        .child(err_msg),
                )
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(8.))
                        .pt(px(2.))
                        .child(
                            button_base(
                                "controls-top-recall-cancel-err",
                                t.tr("Cancel", "取消"),
                                None,
                                BtnVariant::Ghost,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_market.controls.recall_confirm_open = false;
                                cx.notify();
                            })),
                        )
                        .child(
                            button_base(
                                "controls-top-recall-retry",
                                t.tr("Retry", "重试"),
                                Some("RefreshIcon"),
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.request_market_controls_get(pid.clone(), cx);
                                    cx.notify();
                                },
                            )),
                        ),
                );
        }

        Some(card)
    }

    fn render_controls_recall_banner(
        &self,
        snap: &ControlsSnapshot,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let Some(recall) = &snap.recall else {
            return col();
        };
        let busy = self.live_market.controls.is_mutating();
        let confirm_open = self.live_market.controls.recall_confirm_open;
        let pid = snap.plugin_id.clone();
        let recall_id = recall.id.clone();

        let mut banner = col()
            .w_full()
            .p(px(14.))
            .gap(px(8.))
            .rounded(px(10.))
            .bg(t.c("tone-red-fill"))
            .border_1()
            .border_color(t.c("tone-red-edge"))
            .child(
                row()
                    .gap(px(8.))
                    .child(icon("Alert02Icon", 15., t.c("tone-red")))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("tone-red"))
                            .child(if recall.stopped {
                                t.tr("Turned off by a security recall", "因安全召回已自动停用")
                            } else {
                                t.tr("Security recall notice", "安全召回提醒")
                            }),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(18.))
                    .text_color(t.c("shell-ink"))
                    .child(recall.reason.clone()),
            );

        if let Some(advice) = &recall.advice {
            banner = banner.child(
                div()
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(t.c("shell-muted"))
                    .child(advice.clone()),
            );
        }

        if recall.stopped {
            if !confirm_open {
                banner = banner.child(
                    row().pt(px(2.)).child(
                        button_base(
                            "controls-recall-open",
                            t.tr("Turn on anyway…", "仍然启用…"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .when(busy, |b| b.opacity(0.5))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.controls.recall_confirm_open = true;
                            cx.notify();
                        })),
                    ),
                );
            } else {
                banner = banner.child(
                    row()
                        .flex_wrap()
                        .gap(px(8.))
                        .pt(px(4.))
                        .child(
                            button_base(
                                "controls-recall-cancel",
                                t.tr("Cancel", "取消"),
                                None,
                                BtnVariant::Ghost,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_market.controls.recall_confirm_open = false;
                                cx.notify();
                            })),
                        )
                        .child(
                            button_base(
                                "controls-recall-confirm",
                                t.tr("Turn on despite recall", "知晓风险并启用"),
                                None,
                                BtnVariant::Danger,
                                BtnSize::Sm,
                                t,
                            )
                            .when(busy, |b| b.opacity(0.5))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.send_controls_mutation(
                                        MutationKind::SetEnabled,
                                        json!({
                                            "action": "controls.setEnabled",
                                            "pluginId": pid,
                                            "enabled": true,
                                            "acceptRecall": recall_id,
                                        }),
                                        cx,
                                    );
                                },
                            )),
                        ),
                );
            }
        }
        banner
    }

    fn render_controls_crash_banner(&self, snap: &ControlsSnapshot, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let busy = self.live_market.controls.is_mutating();
        let pid = snap.plugin_id.clone();
        let summary = latest_error_summary(&snap.logs).map(|err| {
            if t.zh {
                format!("最近错误：{err}")
            } else {
                format!("Latest error: {err}")
            }
        });
        let body_text = summary.unwrap_or_else(|| {
            t.tr(
                "Its script was stopped after repeated crashes. Re-enable to restart it.",
                "它的脚本因多次崩溃已被停止，重新启用即可重启。",
            )
            .to_owned()
        });

        row()
            .w_full()
            .justify_between()
            .flex_wrap()
            .gap(px(12.))
            .p(px(14.))
            .rounded(px(10.))
            .bg(t.c("tone-red-fill"))
            .border_1()
            .border_color(t.c("tone-red-edge"))
            .child(
                row()
                    .flex_1()
                    .min_w(px(200.))
                    .items_start()
                    .gap(px(10.))
                    .child(icon("Alert02Icon", 16., t.c("tone-red")))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("tone-red"))
                                    .child(t.tr(
                                        "Paused after repeated crashes",
                                        "因多次崩溃已自动停用",
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .line_height(px(17.))
                                    .text_color(t.c("shell-ink"))
                                    .child(body_text),
                            ),
                    ),
            )
            .child(
                button_base(
                    "controls-crash-reenable",
                    if busy {
                        t.tr("Starting…", "启用中…")
                    } else {
                        t.tr("Re-enable", "重新启用")
                    },
                    None,
                    BtnVariant::Primary,
                    BtnSize::Sm,
                    t,
                )
                .when(busy, |b| b.opacity(0.5))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.send_controls_mutation(
                        MutationKind::SetEnabled,
                        json!({
                            "action": "controls.setEnabled",
                            "pluginId": pid,
                            "enabled": true,
                        }),
                        cx,
                    );
                })),
            )
    }

    fn render_controls_program_down_banner(
        &self,
        snap: &ControlsSnapshot,
        prog: &ControlProgramStatus,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_market.controls.is_mutating();
        let pid = snap.plugin_id.clone();
        let prog_name = prog
            .name
            .as_deref()
            .unwrap_or_else(|| t.tr("Plugin program", "插件程序"));
        let title = if prog.state == "down" {
            if t.zh {
                format!("{prog_name} 保持停止状态")
            } else {
                format!("{prog_name} stayed down")
            }
        } else if t.zh {
            format!("{prog_name} 无法启动")
        } else {
            format!("{prog_name} couldn't start")
        };

        row()
            .w_full()
            .justify_between()
            .flex_wrap()
            .gap(px(12.))
            .p(px(14.))
            .rounded(px(10.))
            .bg(t.c("tone-red-fill"))
            .border_1()
            .border_color(t.c("tone-red-edge"))
            .child(
                row()
                    .flex_1()
                    .min_w(px(200.))
                    .items_start()
                    .gap(px(10.))
                    .child(icon("Alert02Icon", 16., t.c("tone-red")))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("tone-red"))
                                    .child(title),
                            )
                            .when_some(prog.problem.as_ref(), |el, prob| {
                                el.child(
                                    div()
                                        .text_size(px(12.))
                                        .line_height(px(17.))
                                        .text_color(t.c("shell-ink"))
                                        .child(prob.clone()),
                                )
                            }),
                    ),
            )
            .child(
                button_base(
                    "controls-program-restart-banner",
                    if busy {
                        t.tr("Starting…", "启动中…")
                    } else {
                        t.tr("Start again", "重新启动")
                    },
                    None,
                    BtnVariant::Primary,
                    BtnSize::Sm,
                    t,
                )
                .when(busy, |b| b.opacity(0.5))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.send_controls_mutation(
                        MutationKind::StartProgram,
                        json!({
                            "action": "controls.startProgram",
                            "pluginId": pid,
                        }),
                        cx,
                    );
                })),
            )
    }

    fn render_controls_project_adds_section(
        &self,
        current_plugin_id: &str,
        asks: &[ControlProjectAddAsk],
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_market.controls.is_project_add_busy();
        let now_ms = now_unix_ms();
        let total = asks.len();

        let mut list = col().w_full().gap(px(10.));
        for (idx, ask) in asks.iter().enumerate() {
            let req_decline = ask.request_id.clone();
            let req_allow = ask.request_id.clone();
            let expired = ask.expires_at <= now_ms;
            let desc = if t.zh {
                format!(
                    "{} 想把 {} 上的这个文件夹添加为侧边栏项目。",
                    ask.plugin_title, ask.host_name
                )
            } else {
                format!(
                    "{} wants to add this folder on {} as a sidebar project.",
                    ask.plugin_title, ask.host_name
                )
            };
            let countdown_text = if expired {
                t.tr("Expired", "已过期").to_owned()
            } else {
                format_countdown(ask.expires_at, now_ms, t)
            };
            let queue_text = if total > 1 {
                if t.zh {
                    format!("{countdown_text} · 第 {} / {} 项", idx + 1, total)
                } else {
                    format!("{countdown_text} · {} of {}", idx + 1, total)
                }
            } else {
                countdown_text
            };

            let mut card = col()
                .w_full()
                .p(px(14.))
                .gap(px(10.))
                .rounded(px(12.))
                .bg(t.c("shell-card"))
                .border_1()
                .border_color(t.c("tone-amber-edge"))
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(
                            row()
                                .gap(px(8.))
                                .child(icon("Folder01Icon", 16., t.c("tone-amber")))
                                .child(
                                    div()
                                        .text_size(px(13.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("shell-strong"))
                                        .child(
                                            t.tr("Add as sidebar project?", "添加为侧边栏项目？"),
                                        ),
                                )
                                .when(ask.plugin_id != current_plugin_id, |el| {
                                    el.child(status_pill(
                                        t,
                                        ask.plugin_title.clone(),
                                        PillTone::Info,
                                    ))
                                }),
                        )
                        .child(status_pill(
                            t,
                            queue_text,
                            if expired {
                                PillTone::Neutral
                            } else {
                                PillTone::Warn
                            },
                        )),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .line_height(px(18.))
                        .text_color(t.c("shell-muted"))
                        .child(desc),
                )
                .child(
                    col()
                        .w_full()
                        .px(px(12.))
                        .py(px(9.))
                        .gap(px(4.))
                        .rounded(px(8.))
                        .bg(t.c("bg-subtle"))
                        .child(
                            div()
                                .font_family("JetBrains Mono")
                                .text_size(px(12.))
                                .text_color(t.c("shell-ink"))
                                .child(ask.path.clone()),
                        )
                        .when(ask.custom_name, |el| {
                            el.child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(if t.zh {
                                        format!("项目名称：{}", ask.name)
                                    } else {
                                        format!("Project name: {}", ask.name)
                                    }),
                            )
                        }),
                );

            if let Some(reason) = &ask.reason {
                card = card.child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(t.c("shell-text"))
                        .child(reason.clone()),
                );
            }

            card = card.child(
                row()
                    .w_full()
                    .justify_end()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        button_base(
                            SharedString::from(format!("controls-proj-decline-{idx}")),
                            t.tr("Decline", "拒绝"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .when(busy || expired, |b| b.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !expired {
                                this.request_controls_answer_project_add(
                                    req_decline.clone(),
                                    false,
                                    cx,
                                );
                            }
                        })),
                    )
                    .child(
                        button_base(
                            SharedString::from(format!("controls-proj-allow-{idx}")),
                            t.tr("Add as project", "添加为项目"),
                            None,
                            BtnVariant::Primary,
                            BtnSize::Sm,
                            t,
                        )
                        .when(busy || expired, |b| b.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !expired {
                                this.request_controls_answer_project_add(
                                    req_allow.clone(),
                                    true,
                                    cx,
                                );
                            }
                        })),
                    ),
            );

            list = list.child(card);
        }
        list
    }

    fn render_controls_lifecycle_and_updates(
        &self,
        snap: &ControlsSnapshot,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_market.controls.is_mutating();
        let pid = snap.plugin_id.clone();

        let mut wrap = col().w_full().gap(px(10.));

        // Quick lifecycle action bar: Reload (dev) / Check updates (remote) / Roll back / Refresh.
        let mut bar = row().w_full().flex_wrap().gap(px(8.));
        if snap.development {
            let pid_reload = pid.clone();
            bar = bar.child(
                button_base(
                    "controls-dev-reload",
                    if busy {
                        t.tr("Reloading…", "重载中…")
                    } else {
                        t.tr("Reload", "重新载入")
                    },
                    Some("RefreshIcon"),
                    BtnVariant::Secondary,
                    BtnSize::Sm,
                    t,
                )
                .when(busy, |b| b.opacity(0.5))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.send_controls_mutation(
                        MutationKind::Reload,
                        json!({ "action": "controls.reload", "pluginId": pid_reload }),
                        cx,
                    );
                })),
            );
        } else if matches!(snap.source_kind.as_str(), "kettu" | "github") {
            let pid_check = pid.clone();
            let cloud_blocked = snap.source_kind == "kettu" && !snap.cloud_enabled;
            bar = bar.child(
                button_base(
                    "controls-check-updates",
                    if busy {
                        t.tr("Checking…", "检查中…")
                    } else {
                        t.tr("Check for updates", "检查更新")
                    },
                    Some("RefreshIcon"),
                    BtnVariant::Secondary,
                    BtnSize::Sm,
                    t,
                )
                .when(busy || cloud_blocked, |b| b.opacity(0.5))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if cloud_blocked {
                        this.notice(
                            this.theme.tr(
                                "Turn on Kettu cloud services to check Marketplace updates.",
                                "请先开启 Kettu 云服务以检查市场更新。",
                            ),
                            cx,
                        );
                        return;
                    }
                    this.send_controls_mutation(
                        MutationKind::CheckUpdates,
                        json!({ "action": "controls.checkUpdates", "pluginId": pid_check }),
                        cx,
                    );
                })),
            );
        }

        if let Some(prev) = &snap.previous
            && let Some(handle) = snap.review_handle.clone()
        {
            let pid_rb = pid.clone();
            let label = match &prev.version {
                Some(ver) if t.zh => format!("回退到 {ver}"),
                Some(ver) => format!("Roll back to {ver}"),
                None => t.tr("Roll back", "回退").to_owned(),
            };
            bar = bar.child(
                button_base(
                    "controls-rollback",
                    label,
                    Some("Undo02Icon"),
                    BtnVariant::Secondary,
                    BtnSize::Sm,
                    t,
                )
                .when(busy, |b| b.opacity(0.5))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.send_controls_mutation(
                        MutationKind::RollBack,
                        json!({
                            "action": "controls.rollBack",
                            "pluginId": pid_rb,
                            "reviewHandle": handle,
                        }),
                        cx,
                    );
                })),
            );
        }

        let pid_refresh = pid.clone();
        bar = bar.child(
            button_base(
                "controls-refresh-all",
                t.tr("Refresh controls", "刷新状态"),
                None,
                BtnVariant::Ghost,
                BtnSize::Sm,
                t,
            )
            .when(self.live_market.controls.is_loading(), |b| b.opacity(0.5))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.refresh_market_controls_all(pid_refresh.clone(), cx);
            })),
        );

        wrap = wrap.child(bar);

        // Dev folder note
        if snap.development
            && let Some(path) = &snap.source_label
        {
            wrap = wrap.child(
                div()
                    .text_size(px(12.))
                    .text_color(t.c("shell-muted"))
                    .child(if t.zh {
                        format!("从 {path} 添加。改动在重新载入后生效。")
                    } else {
                        format!("Added from {path}. Changes show after Reload.")
                    }),
            );
        }

        // Held update banner + inline consent review card (keeps upstream permission review!)
        if let Some(held) = &snap.held_update {
            let next_ver = held.version.as_deref().unwrap_or(&held.revision);
            let banner_title = if t.zh {
                format!("{next_ver} 要求更多权限")
            } else {
                format!("{next_ver} asks for more")
            };
            let review_open = self.live_market.controls.update_review_open;
            wrap = wrap.child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(10.))
                    .p(px(12.))
                    .rounded(px(10.))
                    .bg(t.c("tone-amber-fill"))
                    .border_1()
                    .border_color(t.c("tone-amber-edge"))
                    .child(
                        row()
                            .flex_1()
                            .min_w(px(200.))
                            .gap(px(8.))
                            .child(icon("Alert02Icon", 15., t.c("tone-amber")))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("shell-strong"))
                                            .child(banner_title),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(t.c("shell-muted"))
                                            .child(t.tr(
                                                "It needs permissions the installed version doesn't have. Nothing changes until you update.",
                                                "它需要已安装版本没有的权限，更新之前什么都不会变。",
                                            )),
                                    ),
                            ),
                    )
                    .child(
                        button_base(
                            "controls-held-toggle",
                            if review_open {
                                t.tr("Hide review", "收起审阅")
                            } else {
                                t.tr("Review update", "查看更新")
                            },
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.controls.update_review_open =
                                !this.live_market.controls.update_review_open;
                            cx.notify();
                        })),
                    ),
            );
            if review_open {
                wrap = wrap.child(self.render_controls_held_update_review_card(snap, held, cx));
            }
        } else if let Some(avail) = &snap.available_update {
            // Unchanged-permission available update: direct 1-click Update + Skip version.
            let next_ver = avail.version.as_deref().unwrap_or(&avail.revision);
            let title = if t.zh {
                format!("新版本 {next_ver} 可用")
            } else {
                format!("Version {next_ver} is available")
            };
            let handle_apply = snap.review_handle.clone();
            let handle_decline = snap.review_handle.clone();
            let pid_apply = pid.clone();
            let pid_decline = pid.clone();
            wrap = wrap.child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(10.))
                    .p(px(12.))
                    .rounded(px(10.))
                    .bg(t.c("info-tint"))
                    .child(
                        row()
                            .flex_1()
                            .min_w(px(200.))
                            .gap(px(8.))
                            .child(icon("Download01Icon", 15., t.c("info")))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("shell-strong"))
                                            .child(title),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(t.c("shell-muted"))
                                            .child(t.tr(
                                                "Same permissions as the installed version.",
                                                "与当前版本权限相同，可直接更新。",
                                            )),
                                    ),
                            ),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(6.))
                            .when_some(handle_decline, |el, handle| {
                                el.child(
                                    button_base(
                                        "controls-avail-skip",
                                        t.tr("Skip version", "跳过此版本"),
                                        None,
                                        BtnVariant::Secondary,
                                        BtnSize::Sm,
                                        t,
                                    )
                                    .when(busy, |b| b.opacity(0.5))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.send_controls_mutation(
                                                MutationKind::DeclineUpdate,
                                                json!({
                                                    "action": "controls.declineUpdate",
                                                    "pluginId": pid_decline,
                                                    "reviewHandle": handle,
                                                }),
                                                cx,
                                            );
                                        },
                                    )),
                                )
                            })
                            .when_some(handle_apply, |el, handle| {
                                el.child(
                                    button_base(
                                        "controls-avail-apply",
                                        t.tr("Update", "更新"),
                                        None,
                                        BtnVariant::Primary,
                                        BtnSize::Sm,
                                        t,
                                    )
                                    .when(busy, |b| b.opacity(0.5))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.send_controls_mutation(
                                                MutationKind::ApplyUpdate,
                                                json!({
                                                    "action": "controls.applyUpdate",
                                                    "pluginId": pid_apply,
                                                    "reviewHandle": handle,
                                                    "confirmed": false,
                                                }),
                                                cx,
                                            );
                                        },
                                    )),
                                )
                            }),
                    ),
            );
        } else if let Some(skipped) = &snap.skipped_update {
            // Skipped update banner with direct 1-click restoreUpdate.
            let title = match &skipped.version {
                Some(ver) if t.zh => format!("已跳过版本 {ver}"),
                Some(ver) => format!("Version {ver} was skipped"),
                None => t.tr("An update was skipped", "已跳过一个更新").to_owned(),
            };
            let note = if skipped.permissions.is_empty() {
                t.tr(
                    "You won't be reminded of this version unless you restore it.",
                    "在重新提醒之前不会再次提示此版本。",
                )
                .to_owned()
            } else {
                let names = skipped
                    .permissions
                    .iter()
                    .map(|p| p.permission.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                if t.zh {
                    format!("它请求的新权限：{names}")
                } else {
                    format!("Additional permissions requested: {names}")
                }
            };
            let handle_restore = snap.review_handle.clone();
            let pid_restore = pid.clone();
            wrap = wrap.child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(10.))
                    .p(px(12.))
                    .rounded(px(10.))
                    .bg(t.c("bg-subtle"))
                    .child(
                        row()
                            .flex_1()
                            .min_w(px(200.))
                            .gap(px(8.))
                            .child(icon("InformationCircleIcon", 15., t.c("shell-muted")))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("shell-ink"))
                                            .child(title),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(t.c("shell-muted"))
                                            .child(note),
                                    ),
                            ),
                    )
                    .when_some(handle_restore, |el, handle| {
                        el.child(
                            button_base(
                                "controls-restore-skipped",
                                t.tr("Restore update", "重新提醒"),
                                None,
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .when(busy, |b| b.opacity(0.5))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.send_controls_mutation(
                                        MutationKind::RestoreUpdate,
                                        json!({
                                            "action": "controls.restoreUpdate",
                                            "pluginId": pid_restore,
                                            "reviewHandle": handle,
                                        }),
                                        cx,
                                    );
                                },
                            )),
                        )
                    }),
            );
        }

        if let Some(err) = &snap.update_error
            && snap.held_update.is_none()
        {
            wrap = wrap.child(
                row()
                    .w_full()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(9.))
                    .rounded(px(8.))
                    .bg(t.c("settings-warn-bg"))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("settings-warn-ink"))
                            .child(if t.zh {
                                format!("无法检查更新：{err}")
                            } else {
                                format!("Couldn't check for an update: {err}")
                            }),
                    ),
            );
        }

        for skipped in &snap.skipped_skills {
            wrap = wrap.child(
                div()
                    .text_size(px(12.))
                    .text_color(t.c("shell-muted"))
                    .child(if t.zh {
                        format!(
                            "技能 {} 未添加：已有同名技能来自 {}。",
                            skipped.name, skipped.from
                        )
                    } else {
                        format!(
                            "Skill {} wasn't added: a skill with that name already exists from {}.",
                            skipped.name, skipped.from
                        )
                    }),
            );
        }

        wrap
    }

    fn render_controls_held_update_review_card(
        &self,
        snap: &ControlsSnapshot,
        held: &ControlHeldUpdate,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_market.controls.is_mutating();
        let show_unchanged = self.live_market.controls.show_unchanged_perms;
        let cur_ver = snap.version.as_deref().unwrap_or("—");
        let next_ver = held.version.as_deref().unwrap_or(&held.revision);
        let title = if t.zh {
            format!("把 {} 更新到 {next_ver}", snap.title)
        } else {
            format!("Update {} to {next_ver}", snap.title)
        };
        let subtitle = if t.zh {
            format!("从 {cur_ver} 更新到 {next_ver}，以下权限或能力为本次新增：")
        } else {
            format!("Updating from {cur_ver} to {next_ver} adds the following capabilities:")
        };

        let mut card = card_surface(t)
            .p(px(14.))
            .gap(px(10.))
            .border_color(t.c("tone-amber-edge"))
            .child(
                col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-strong"))
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("shell-muted"))
                            .child(subtitle),
                    ),
            );

        if held.script {
            card = card.child(row().gap(px(6.)).child(status_pill(
                t,
                t.tr("Now runs a script", "现在会运行脚本"),
                PillTone::Warn,
            )));
        }
        if held.native {
            card = card.child(row().gap(px(6.)).child(status_pill(
                t,
                t.tr(
                    "Adds or changes native integration",
                    "新增或更改原生扩展能力",
                ),
                PillTone::Bad,
            )));
        }

        for server in &held.servers {
            let change_lbl = if server.change == "changed" {
                t.tr("Changes MCP server", "更改 MCP 服务器")
            } else {
                t.tr("Adds MCP server", "新增 MCP 服务器")
            };
            card = card.child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(t.c("bg-subtle"))
                    .child(
                        col()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-ink"))
                                    .child(format!("{change_lbl} {}", server.name)),
                            )
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(11.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(format!("{} · {}", server.server_type, server.target)),
                            ),
                    )
                    .when(server.high_risk, |el| {
                        el.child(status_pill(t, t.tr("High risk", "高风险"), PillTone::Bad))
                    }),
            );
        }

        for perm in &held.added_permissions {
            let (risk_lbl, risk_tone) = match perm.risk.as_str() {
                "high" => (t.tr("High", "高风险"), PillTone::Bad),
                "caution" => (t.tr("Caution", "需注意"), PillTone::Warn),
                _ => (t.tr("Normal", "常规"), PillTone::Neutral),
            };
            card = card.child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(8.))
                    .bg(t.c("bg-subtle"))
                    .child(
                        row()
                            .min_w_0()
                            .gap(px(6.))
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(12.))
                                    .text_color(t.c("shell-ink"))
                                    .child(perm.permission.clone()),
                            )
                            .when(perm.is_network, |el| {
                                el.child(status_pill(
                                    t,
                                    perm.domain
                                        .clone()
                                        .unwrap_or_else(|| t.tr("Network", "网络").to_owned()),
                                    PillTone::Info,
                                ))
                            }),
                    )
                    .child(status_pill(t, risk_lbl, risk_tone)),
            );
        }

        if !held.unchanged_permissions.is_empty() {
            let count = held.unchanged_permissions.len();
            let toggle_lbl = if t.zh {
                format!("没有变化的权限（{count} 项）")
            } else {
                format!("Unchanged permissions ({count})")
            };
            card =
                card.child(
                    col()
                        .gap(px(6.))
                        .child(
                            button_base(
                                "controls-held-unchanged-toggle",
                                toggle_lbl,
                                Some(if show_unchanged {
                                    "ArrowDown01Icon"
                                } else {
                                    "ArrowRight01Icon"
                                }),
                                BtnVariant::Ghost,
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_market.controls.show_unchanged_perms =
                                    !this.live_market.controls.show_unchanged_perms;
                                cx.notify();
                            })),
                        )
                        .when(show_unchanged, |el| {
                            el.child(row().flex_wrap().gap(px(6.)).children(
                                held.unchanged_permissions.iter().map(|p| {
                                    status_pill(t, p.permission.clone(), PillTone::Neutral)
                                }),
                            ))
                        }),
                );
        }

        let pid_decline = snap.plugin_id.clone();
        let pid_apply = snap.plugin_id.clone();
        let handle_decline = snap.review_handle.clone();
        let handle_apply = snap.review_handle.clone();

        card.child(
            row()
                .w_full()
                .justify_end()
                .flex_wrap()
                .gap(px(8.))
                .pt(px(4.))
                .child(
                    button_base(
                        "controls-held-cancel",
                        t.tr("Cancel", "取消"),
                        None,
                        BtnVariant::Ghost,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_market.controls.update_review_open = false;
                        cx.notify();
                    })),
                )
                .when_some(handle_decline, |el, handle| {
                    el.child(
                        button_base(
                            "controls-held-decline",
                            t.tr("Stay on current version", "留在当前版本"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .when(busy, |b| b.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.send_controls_mutation(
                                MutationKind::DeclineUpdate,
                                json!({
                                    "action": "controls.declineUpdate",
                                    "pluginId": pid_decline,
                                    "reviewHandle": handle,
                                }),
                                cx,
                            );
                        })),
                    )
                })
                .when_some(handle_apply, |el, handle| {
                    el.child(
                        button_base(
                            "controls-held-apply",
                            t.tr("Update", "更新"),
                            None,
                            BtnVariant::Primary,
                            BtnSize::Sm,
                            t,
                        )
                        .when(busy, |b| b.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.send_controls_mutation(
                                MutationKind::ApplyUpdate,
                                json!({
                                    "action": "controls.applyUpdate",
                                    "pluginId": pid_apply,
                                    "reviewHandle": handle,
                                    "confirmed": true,
                                }),
                                cx,
                            );
                        })),
                    )
                }),
        )
    }

    fn render_controls_settings_section(
        &self,
        snap: &ControlsSnapshot,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let attention = snap.enabled && !snap.missing_setting_titles.is_empty();

        // Group settings by upstream `settingSections` headings.
        struct SettingGroup<'a> {
            heading: Option<(&'a str, &'a str)>,
            settings: Vec<&'a ControlSetting>,
        }
        let mut groups: Vec<SettingGroup<'_>> = Vec::new();
        for setting in &snap.settings {
            let heading = snap
                .setting_sections
                .iter()
                .find(|s| s.before == setting.key)
                .map(|s| (s.title.as_str(), s.description.as_str()));
            if heading.is_some() || groups.is_empty() {
                groups.push(SettingGroup {
                    heading,
                    settings: Vec::new(),
                });
            }
            if let Some(group) = groups.last_mut() {
                group.settings.push(setting);
            }
        }

        let mut container =
            col()
                .w_full()
                .gap(px(10.))
                .child(section_heading(t.tr("Settings", "设置"), None, t));

        for (group_idx, group) in groups.into_iter().enumerate() {
            if group.settings.is_empty() {
                continue;
            }
            if let Some((sec_title, sec_desc)) = group.heading {
                container = container.child(
                    col()
                        .gap(px(2.))
                        .pt(px(if group_idx == 0 { 0. } else { 4. }))
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(text_medium(sec_title))
                                .text_color(t.c("shell-ink"))
                                .child(sec_title.to_owned()),
                        )
                        .when(!sec_desc.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("shell-muted"))
                                    .child(sec_desc.to_owned()),
                            )
                        }),
                );
            }
            let group_missing = attention
                && group
                    .settings
                    .iter()
                    .any(|s| snap.missing_setting_titles.contains(&s.title));
            let card = card_surface(t)
                .overflow_hidden()
                .when(group_missing, |el| el.border_color(t.c("tone-amber-edge")))
                .children(
                    group
                        .settings
                        .into_iter()
                        .enumerate()
                        .map(|(idx, setting)| {
                            self.render_controls_setting_row(snap, setting, idx, cx)
                        }),
                );
            container = container.child(card);
        }

        if attention {
            let missing_list = snap
                .missing_setting_titles
                .join(if t.zh { "、" } else { ", " });
            container = container.child(
                row()
                    .gap(px(6.))
                    .child(icon("Alert02Icon", 14., t.c("tone-amber")))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("tone-amber"))
                            .child(if t.zh {
                                format!("填好 {missing_list} 就能用了。")
                            } else {
                                format!("Set {missing_list} to start using it.")
                            }),
                    ),
            );
        }

        container
    }

    fn decorate_controls_setting_row(
        &self,
        row_el: Div,
        plugin_id: &str,
        setting_key: &str,
    ) -> gpui::Stateful<Div> {
        let t = self.theme;
        let state = &self.live_market.controls;
        let is_highlighted = state.is_setting_highlighted(plugin_id, setting_key);
        let epoch = state.highlight_epoch;
        let scroll_to_reveal = state.take_setting_scroll_handle(plugin_id, setting_key);
        let row_focus = state.setting_row_focus_handles.get(setting_key);

        let mut base = row_el
            .id(SharedString::from(format!(
                "controls-setting-row-{plugin_id}-{setting_key}"
            )))
            .relative();
        if let Some(handle) = row_focus {
            base = base
                .track_focus(handle)
                .focus_visible(move |s| s.border_1().border_color(t.c("focus")));
        }
        if is_highlighted {
            let mark = div()
                .absolute()
                .top(px(3.))
                .bottom(px(3.))
                .left(px(4.))
                .right(px(4.))
                .rounded(px(9.))
                .bg(t.c("mark"));
            if t.reduce_motion {
                base = base.child(mark);
            } else {
                base = base.child(mark.with_animation(
                    SharedString::from(format!("controls-setting-highlight-{epoch}")),
                    Animation::new(Duration::from_millis(1800)),
                    |el, progress| el.opacity((progress.min(1. - progress) * 3.).clamp(0., 1.)),
                ));
            }
        }
        if let Some(scroll) = scroll_to_reveal {
            base = base.child(
                gpui::canvas(
                    move |bounds, window, _| {
                        let scroll = scroll.clone();
                        window.on_next_frame(move |window, _| {
                            let viewport = scroll.bounds();
                            if viewport.size.height > px(0.) {
                                let mut offset = scroll.offset();
                                offset.y += viewport.center().y - bounds.center().y;
                                scroll.set_offset(offset);
                                window.refresh();
                            }
                        });
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            );
        }
        base
    }

    fn render_controls_setting_row(
        &self,
        snap: &ControlsSnapshot,
        setting: &ControlSetting,
        idx: usize,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let t = self.theme;
        let busy = self.live_market.controls.is_mutating();
        let field_error = self.live_market.controls.field_errors.get(&setting.key);
        let shortcut_err = if setting.setting_type == "shortcut"
            && self.live_market.controls.recording_shortcut_key.as_deref()
                == Some(setting.key.as_str())
        {
            self.live_market.controls.shortcut_error.as_deref()
        } else {
            None
        };

        let reach_note = setting.reach.as_deref().and_then(|reach| match reach {
            "open" => Some(t.tr("Accessible to this plugin.", "此插件可访问该路径。")),
            "nothing" => Some(t.tr(
                "Too broad to open directly.",
                "范围过大，插件无法直接访问。",
            )),
            "unchosen" => Some(t.tr(
                "Default path not opened until confirmed.",
                "默认路径在确认前不会开放。",
            )),
            _ => None,
        });

        let label_col = col()
            .flex_1()
            .min_w(px(180.))
            .gap(px(2.))
            .child(
                row()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(text_medium(&setting.title))
                            .text_color(t.c("shell-ink"))
                            .child(setting.title.clone()),
                    )
                    .when(setting.required, |el| {
                        el.child(status_pill(t, t.tr("Required", "必填"), PillTone::Warn))
                    }),
            )
            .when(!setting.description.is_empty(), |el| {
                el.child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(t.c("shell-muted"))
                        .child(setting.description.clone()),
                )
            })
            .when_some(reach_note, |el, note| {
                el.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("shell-faint"))
                        .child(note),
                )
            })
            .when_some(shortcut_err, |el, err| {
                el.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("tone-red"))
                        .child(err.to_owned()),
                )
            })
            .when_some(field_error, |el, err| {
                el.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("tone-red"))
                        .child(err.clone()),
                )
            });

        // Multi-line `text` settings stack full-width below the label, matching upstream `RowShell`.
        if setting.setting_type == "text" {
            let key_clear = setting.key.clone();
            let key_esc = setting.key.clone();
            let mut block = self
                .decorate_controls_setting_row(
                    col()
                        .w_full()
                        .px(px(14.))
                        .py(px(11.))
                        .gap(px(8.))
                        .when(idx > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        }),
                    &snap.plugin_id,
                    &setting.key,
                )
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .gap(px(10.))
                        .child(label_col)
                        .when(setting.is_set && !setting.required, |el| {
                            el.child(
                                button_base(
                                    SharedString::from(format!("controls-clear-{}", setting.key)),
                                    t.tr("Clear", "清除"),
                                    None,
                                    BtnVariant::Ghost,
                                    BtnSize::Xs,
                                    t,
                                )
                                .when(busy, |b| b.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.send_controls_set_setting(
                                            key_clear.clone(),
                                            json!(""),
                                            cx,
                                        );
                                    },
                                )),
                            )
                        }),
                );
            if let Some(area) = self.live_market.controls.textarea_inputs.get(&setting.key) {
                block = block.child(
                    div()
                        .w_full()
                        .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                            if ev.keystroke.key == "escape" {
                                cx.stop_propagation();
                                this.revert_controls_field_input(&key_esc, window, cx);
                            }
                        }))
                        .child(kettu_textarea(&area.entity, 96., false, t)),
                );
            }
            return block;
        }

        let control = self.render_controls_setting_widget(snap, setting, busy, cx);

        self.decorate_controls_setting_row(
            col()
                .w_full()
                .px(px(14.))
                .py(px(11.))
                .gap(px(8.))
                .when(idx > 0, |el| {
                    el.border_t_1().border_color(t.c("border-subtle"))
                }),
            &snap.plugin_id,
            &setting.key,
        )
        .child(
            row()
                .w_full()
                .justify_between()
                .flex_wrap()
                .gap(px(12.))
                .child(label_col)
                .child(control),
        )
    }

    fn render_controls_setting_widget(
        &self,
        snap: &ControlsSnapshot,
        setting: &ControlSetting,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let key = setting.key.clone();

        match setting.setting_type.as_str() {
            "boolean" => {
                let checked = setting.value.as_bool().unwrap_or(false);
                row().child(
                    toggle_switch(
                        SharedString::from(format!("controls-bool-{key}")),
                        checked,
                        t,
                    )
                    .when(busy, |el| el.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.send_controls_set_setting(key.clone(), json!(!checked), cx);
                    })),
                )
            }
            "select" => {
                let current = setting.value.as_str().unwrap_or("");
                let current_title = setting
                    .options
                    .iter()
                    .find(|o| o.value == current)
                    .map(|o| o.title.clone())
                    .unwrap_or_else(|| {
                        if current.is_empty() {
                            t.tr("Not set", "未选择").to_owned()
                        } else {
                            current.to_owned()
                        }
                    });
                let is_open = self.live_market.controls.open_select_key.as_deref() == Some(&key);
                let key_toggle = key.clone();
                col()
                    .items_end()
                    .gap(px(6.))
                    .child(
                        button_base(
                            SharedString::from(format!("controls-sel-{key}")),
                            current_title,
                            Some("ArrowDown01Icon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .when(busy, |b| b.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.live_market.controls.open_select_key.as_deref()
                                == Some(key_toggle.as_str())
                            {
                                this.live_market.controls.open_select_key = None;
                            } else {
                                this.live_market.controls.open_select_key =
                                    Some(key_toggle.clone());
                            }
                            cx.notify();
                        })),
                    )
                    .when(is_open, |el| {
                        el.child(row().flex_wrap().gap(px(6.)).children(
                            setting.options.iter().enumerate().map(|(i, opt)| {
                                let active = opt.value == current;
                                let k = key.clone();
                                let val = opt.value.clone();
                                button_base(
                                    SharedString::from(format!("controls-sel-opt-{key}-{i}")),
                                    opt.title.clone(),
                                    if active { Some("Tick02Icon") } else { None },
                                    if active {
                                        BtnVariant::Primary
                                    } else {
                                        BtnVariant::Secondary
                                    },
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.send_controls_set_setting(k.clone(), json!(val), cx);
                                    },
                                ))
                            }),
                        ))
                    })
            }
            "multiselect" => {
                let picked: Vec<String> = setting
                    .value
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                let all_values: Vec<String> =
                    setting.options.iter().map(|o| o.value.clone()).collect();
                row()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(setting.options.iter().enumerate().map(|(i, opt)| {
                        let active = picked.iter().any(|v| v == &opt.value);
                        let k = key.clone();
                        let opt_val = opt.value.clone();
                        // Preserve declared option order, matching upstream MultiSelectSetting.
                        let next_vals: Vec<String> = all_values
                            .iter()
                            .filter(|v| {
                                if *v == &opt_val {
                                    !active
                                } else {
                                    picked.iter().any(|p| p == *v)
                                }
                            })
                            .cloned()
                            .collect();
                        button_base(
                            SharedString::from(format!("controls-multi-{key}-{i}")),
                            opt.title.clone(),
                            if active { Some("Tick02Icon") } else { None },
                            if active {
                                BtnVariant::Primary
                            } else {
                                BtnVariant::Secondary
                            },
                            BtnSize::Xs,
                            t,
                        )
                        .when(busy, |b| b.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.send_controls_set_setting(k.clone(), json!(next_vals), cx);
                        }))
                    }))
            }
            "folder" | "file" => self.render_controls_path_widget(setting, busy, cx),
            "shortcut" => self.render_controls_shortcut_widget(setting, busy, cx),
            "color" => self.render_controls_color_widget(setting, busy, cx),
            "date" => self.render_controls_date_widget(setting, busy, cx),
            "agent" => self.render_controls_agent_widget(snap, setting, busy, cx),
            "model" => self.render_controls_model_widget(snap, setting, busy, cx),
            "secret" => self.render_controls_secret_widget(setting, busy, cx),
            _ => {
                // string, url, number: auto-saves on Blur & Enter (no redundant Save button).
                let is_number = setting.setting_type == "number";
                let input_w = if is_number { 120. } else { 230. };
                let key_clear = key.clone();
                let key_esc = key.clone();
                let clear_val = if is_number { Value::Null } else { json!("") };
                let mut bar = row().flex_wrap().gap(px(6.));
                if let Some(managed) = self.live_market.controls.field_inputs.get(&key) {
                    bar = bar.child(
                        div()
                            .w(px(input_w))
                            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                                if ev.keystroke.key == "escape" {
                                    cx.stop_propagation();
                                    this.revert_controls_field_input(&key_esc, window, cx);
                                }
                            }))
                            .child(kettu_input(&managed.entity, None, false, 30., t)),
                    );
                }
                if let Some(unit) = &setting.unit {
                    bar = bar.child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("shell-muted"))
                            .child(unit.clone()),
                    );
                }
                if setting.is_set && !setting.required {
                    bar = bar.child(
                        button_base(
                            SharedString::from(format!("controls-clear-{key}")),
                            t.tr("Clear", "清除"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Xs,
                            t,
                        )
                        .when(busy, |b| b.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.send_controls_set_setting(
                                key_clear.clone(),
                                clear_val.clone(),
                                cx,
                            );
                        })),
                    );
                }
                bar
            }
        }
    }

    fn render_controls_path_widget(
        &self,
        setting: &ControlSetting,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let key = setting.key.clone();
        let is_folder = setting.setting_type == "folder";
        let held = setting.value.as_str().unwrap_or("").trim();
        let key_clear = key.clone();

        if self.is_remote_workspace() {
            let key_esc = key.clone();
            let mut bar = row().flex_wrap().items_center().gap(px(6.));
            if let Some(managed) = self.live_market.controls.field_inputs.get(&key) {
                bar = bar.child(
                    div()
                        .w(px(260.))
                        .max_w_full()
                        .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                            if ev.keystroke.key == "escape" {
                                cx.stop_propagation();
                                this.revert_controls_field_input(&key_esc, window, cx);
                            }
                        }))
                        .child(kettu_input(
                            &managed.entity,
                            Some(if is_folder {
                                "Folder01Icon"
                            } else {
                                "File01Icon"
                            }),
                            false,
                            30.,
                            t,
                        )),
                );
            }
            if !held.is_empty() && !setting.required {
                bar = bar.child(
                    button_base(
                        SharedString::from(format!("controls-path-clear-{key}")),
                        t.tr("Clear", "清除"),
                        None,
                        BtnVariant::Ghost,
                        BtnSize::Xs,
                        t,
                    )
                    .when(busy, |b| b.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.send_controls_set_setting(key_clear.clone(), json!(""), cx);
                    })),
                );
            }
            return bar;
        }

        let key_pick = key.clone();
        let choose_label = if held.is_empty() {
            t.tr("Choose…", "选择…")
        } else {
            t.tr("Change…", "更改…")
        };

        row()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .child(if held.is_empty() {
                div()
                    .text_size(px(12.))
                    .text_color(t.c("shell-faint"))
                    .child(t.tr("Not set", "未设置"))
            } else {
                div()
                    .max_w(px(240.))
                    .truncate()
                    .px(px(8.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .bg(t.c("bg-subtle"))
                    .font_family("JetBrains Mono")
                    .text_size(px(11.5))
                    .text_color(t.c("shell-ink"))
                    .child(held.to_owned())
            })
            .when(!held.is_empty() && !setting.required, |el| {
                el.child(
                    button_base(
                        SharedString::from(format!("controls-path-clear-{key}")),
                        t.tr("Clear", "清除"),
                        None,
                        BtnVariant::Ghost,
                        BtnSize::Xs,
                        t,
                    )
                    .when(busy, |b| b.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.send_controls_set_setting(key_clear.clone(), json!(""), cx);
                    })),
                )
            })
            .child(
                button_base(
                    SharedString::from(format!("controls-path-pick-{key}")),
                    choose_label,
                    Some(if is_folder {
                        "Folder01Icon"
                    } else {
                        "File01Icon"
                    }),
                    BtnVariant::Secondary,
                    BtnSize::Sm,
                    t,
                )
                .when(busy, |b| b.opacity(0.5))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.pick_controls_path_setting(key_pick.clone(), is_folder, cx);
                })),
            )
    }

    fn render_controls_shortcut_widget(
        &self,
        setting: &ControlSetting,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let key = setting.key.clone();
        let held = setting.value.as_str().unwrap_or("").trim();
        let recording =
            self.live_market.controls.recording_shortcut_key.as_deref() == Some(key.as_str());
        let has_error = recording && self.live_market.controls.shortcut_error.is_some();
        let key_clear = key.clone();
        let key_toggle = key.clone();
        let key_record = key.clone();

        let mut recorder = row()
            .id(SharedString::from(format!("controls-shortcut-rec-{key}")))
            .role(gpui::Role::Button)
            .cursor_pointer()
            .h(px(30.))
            .px(px(10.))
            .gap(px(6.))
            .rounded(px(7.))
            .border_1()
            .border_color(if has_error {
                t.c("tone-red-edge")
            } else if recording {
                t.c("control-on")
            } else {
                t.c("border-default")
            })
            .bg(if recording {
                t.c("control-on-tint")
            } else {
                t.c("bg-subtle")
            })
            .text_size(px(12.))
            .text_color(if recording {
                t.c("shell-ink")
            } else {
                t.c("shell-muted")
            })
            .hover(|s| s.bg(t.c("bg-hover")))
            .when_some(
                self.live_market.controls.shortcut_focus_handles.get(&key),
                |el, handle| el.track_focus(handle),
            )
            .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if this.live_market.controls.recording_shortcut_key.as_deref()
                    != Some(key_record.as_str())
                {
                    return;
                }
                cx.stop_propagation();
                window.prevent_default();
                if !event.is_held {
                    this.record_controls_shortcut_key(key_record.clone(), &event.keystroke, cx);
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                if !busy {
                    this.toggle_controls_shortcut_recording(key_toggle.clone(), window, cx);
                }
            }))
            .child(if recording {
                div().text_color(t.c("shell-ink")).child(t.tr(
                    "Press shortcut… (Esc to cancel)",
                    "请按下快捷键…（Esc 取消）",
                ))
            } else if !held.is_empty() {
                kbd_combo(t, &combo_to_caps(held))
            } else {
                div()
                    .text_color(t.c("shell-faint"))
                    .child(t.tr("Click to record", "点击录制快捷键"))
            });

        if busy {
            recorder = recorder.opacity(0.5);
        }

        row()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .when(!held.is_empty() && !recording && !setting.required, |el| {
                el.child(
                    button_base(
                        SharedString::from(format!("controls-shortcut-clear-{key}")),
                        t.tr("Clear", "清除"),
                        None,
                        BtnVariant::Ghost,
                        BtnSize::Xs,
                        t,
                    )
                    .when(busy, |b| b.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.send_controls_set_setting(key_clear.clone(), json!(""), cx);
                    })),
                )
            })
            .child(recorder)
    }

    fn render_controls_color_widget(
        &self,
        setting: &ControlSetting,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let key = setting.key.clone();
        let held = setting.value.as_str().unwrap_or("").trim();
        let key_clear = key.clone();
        let key_esc = key.clone();

        let mut bar = row().flex_wrap().items_center().gap(px(6.));
        if !held.is_empty() && !setting.required {
            bar = bar.child(
                button_base(
                    SharedString::from(format!("controls-color-clear-{key}")),
                    t.tr("Clear", "清除"),
                    None,
                    BtnVariant::Ghost,
                    BtnSize::Xs,
                    t,
                )
                .when(busy, |b| b.opacity(0.5))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.send_controls_set_setting(key_clear.clone(), json!(""), cx);
                })),
            );
        }
        if let Some(picker) = self.live_market.controls.color_pickers.get(&key) {
            bar = bar.child(
                ColorPicker::new(&picker.entity)
                    .accessibility_label(setting.title.clone())
                    .featured_colors(COLOR_SWATCHES.into_iter().map(|c| rgb(c).into()).collect()),
            );
        }
        if let Some(managed) = self.live_market.controls.field_inputs.get(&key) {
            bar = bar.child(
                div()
                    .w(px(100.))
                    .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                        if ev.keystroke.key == "escape" {
                            cx.stop_propagation();
                            this.revert_controls_field_input(&key_esc, window, cx);
                        }
                    }))
                    .child(kettu_input(&managed.entity, None, true, 30., t)),
            );
        }
        bar
    }

    fn render_controls_date_widget(
        &self,
        setting: &ControlSetting,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let key = setting.key.clone();
        let held = setting.value.as_str().unwrap_or("").trim();
        let is_open = self.live_market.controls.open_date_key.as_deref() == Some(key.as_str());
        let key_toggle = key.clone();
        let key_clear = key.clone();

        let trigger_bar = row()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .when(!held.is_empty() && !setting.required, |el| {
                el.child(
                    button_base(
                        SharedString::from(format!("controls-date-clear-{key}")),
                        t.tr("Clear", "清除"),
                        None,
                        BtnVariant::Ghost,
                        BtnSize::Xs,
                        t,
                    )
                    .when(busy, |b| b.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.send_controls_set_setting(key_clear.clone(), json!(""), cx);
                    })),
                )
            })
            .child(
                button_base(
                    SharedString::from(format!("controls-date-trigger-{key}")),
                    if held.is_empty() {
                        t.tr("Not set", "未选择").to_owned()
                    } else {
                        held.to_owned()
                    },
                    Some("Calendar03Icon"),
                    BtnVariant::Secondary,
                    BtnSize::Sm,
                    t,
                )
                .when(busy, |b| b.opacity(0.5))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.toggle_controls_date_picker(key_toggle.clone(), cx);
                })),
            );

        if !is_open {
            return col().items_end().child(trigger_bar);
        }

        let year = self.live_market.controls.date_view_year;
        let month = self.live_market.controls.date_view_month.clamp(1, 12);
        let selected_ymd = parse_ymd(held);
        let today = ymd_from_unix_ms(now_unix_ms());
        let first_wd = weekday_sunday0(year, month, 1) as usize;
        let dim = days_in_month(year, month);
        let weekday_labels: [&str; 7] = if t.zh {
            ["日", "一", "二", "三", "四", "五", "六"]
        } else {
            ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"]
        };

        let mut cells: Vec<Option<u32>> = vec![None; first_wd];
        for d in 1..=dim {
            cells.push(Some(d));
        }
        while !cells.len().is_multiple_of(7) {
            cells.push(None);
        }

        let key_today = key.clone();
        let cal_head = row()
            .w_full()
            .justify_between()
            .items_center()
            .gap(px(6.))
            .child(
                button_base(
                    SharedString::from(format!("controls-date-prev-{key}")),
                    "<",
                    None,
                    BtnVariant::Ghost,
                    BtnSize::Xs,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    let (ny, nm) = shift_month(
                        this.live_market.controls.date_view_year,
                        this.live_market.controls.date_view_month,
                        -1,
                    );
                    this.live_market.controls.date_view_year = ny;
                    this.live_market.controls.date_view_month = nm;
                    cx.notify();
                })),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-ink"))
                    .child(format_month_heading(year, month, t)),
            )
            .child(
                row()
                    .gap(px(4.))
                    .child(
                        button_base(
                            SharedString::from(format!("controls-date-today-{key}")),
                            t.tr("Today", "今天"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let ymd = format_ymd(today.0, today.1, today.2);
                            this.send_controls_set_setting(key_today.clone(), json!(ymd), cx);
                        })),
                    )
                    .child(
                        button_base(
                            SharedString::from(format!("controls-date-next-{key}")),
                            ">",
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            let (ny, nm) = shift_month(
                                this.live_market.controls.date_view_year,
                                this.live_market.controls.date_view_month,
                                1,
                            );
                            this.live_market.controls.date_view_year = ny;
                            this.live_market.controls.date_view_month = nm;
                            cx.notify();
                        })),
                    ),
            );

        let wk_row = row()
            .gap(px(2.))
            .children(weekday_labels.into_iter().map(|lbl| {
                div()
                    .w(px(30.))
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.))
                    .text_color(t.c("shell-faint"))
                    .child(lbl)
            }));

        let mut weeks = col().gap(px(2.)).child(wk_row);
        for week in cells.chunks(7) {
            let mut wk = row().gap(px(2.));
            for slot in week {
                if let Some(day) = *slot {
                    let is_selected = selected_ymd == Some((year, month, day));
                    let is_today = today == (year, month, day);
                    let k_pick = key.clone();
                    let val = format_ymd(year, month, day);
                    wk = wk.child(
                        div()
                            .id(SharedString::from(format!("controls-date-d-{key}-{day}")))
                            .role(gpui::Role::Button)
                            .cursor_pointer()
                            .w(px(30.))
                            .h(px(28.))
                            .rounded(px(6.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.))
                            .bg(if is_selected {
                                t.c("control-on")
                            } else if is_today {
                                t.c("control-on-tint")
                            } else {
                                gpui::transparent_black()
                            })
                            .text_color(if is_selected {
                                t.c("bg-surface")
                            } else {
                                t.c("shell-ink")
                            })
                            .hover(|s| {
                                s.bg(if is_selected {
                                    t.c("control-on")
                                } else {
                                    t.c("bg-hover")
                                })
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.send_controls_set_setting(k_pick.clone(), json!(val), cx);
                            }))
                            .child(day.to_string()),
                    );
                } else {
                    wk = wk.child(div().w(px(30.)).h(px(28.)));
                }
            }
            weeks = weeks.child(wk);
        }

        let popover = card_surface(t)
            .p(px(10.))
            .gap(px(8.))
            .child(cal_head)
            .child(weeks);

        col()
            .items_end()
            .gap(px(6.))
            .child(trigger_bar)
            .child(popover)
    }

    fn render_controls_agent_widget(
        &self,
        snap: &ControlsSnapshot,
        setting: &ControlSetting,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let key = setting.key.clone();
        let current = setting.value.as_str().unwrap_or("");
        let is_open = self.live_market.controls.open_agent_key.as_deref() == Some(key.as_str());
        let current_label = if current.is_empty() {
            t.tr("Not set", "未选择").to_owned()
        } else {
            snap.available_agents
                .iter()
                .find(|a| a.id == current)
                .map_or_else(|| current.to_owned(), |a| a.name.clone())
        };
        let key_toggle = key.clone();
        let key_clear = key.clone();

        let trigger = row()
            .id(SharedString::from(format!("controls-agent-trigger-{key}")))
            .role(gpui::Role::Button)
            .cursor_pointer()
            .h(px(30.))
            .px(px(10.))
            .gap(px(6.))
            .rounded(px(7.))
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(t.c("border-default"))
            .hover(|s| s.bg(t.c("bg-hover")))
            .when(busy, |el| el.opacity(0.5))
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.live_market.controls.open_agent_key.as_deref() == Some(key_toggle.as_str())
                {
                    this.live_market.controls.open_agent_key = None;
                } else {
                    this.live_market.controls.open_agent_key = Some(key_toggle.clone());
                    this.live_market.controls.open_select_key = None;
                    this.live_market.controls.open_model_key = None;
                    this.live_market.controls.open_date_key = None;
                }
                cx.notify();
            }))
            .when(!current.is_empty(), |el| {
                el.child(agent_mark(current, 14., t))
            })
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(if current.is_empty() {
                        t.c("shell-faint")
                    } else {
                        t.c("shell-ink")
                    })
                    .child(current_label),
            )
            .child(icon("ArrowDown01Icon", 12., t.c("shell-muted")));

        col()
            .items_end()
            .gap(px(6.))
            .child(trigger)
            .when(is_open, |el| {
                el.child(
                    row()
                        .flex_wrap()
                        .gap(px(6.))
                        .child(
                            button_base(
                                SharedString::from(format!("controls-agent-none-{key}")),
                                t.tr("Not set", "未选择"),
                                if current.is_empty() {
                                    Some("Tick02Icon")
                                } else {
                                    None
                                },
                                if current.is_empty() {
                                    BtnVariant::Primary
                                } else {
                                    BtnVariant::Secondary
                                },
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.send_controls_set_setting(
                                        key_clear.clone(),
                                        json!(""),
                                        cx,
                                    );
                                },
                            )),
                        )
                        .children(snap.available_agents.iter().enumerate().map(|(i, agent)| {
                            let active = current == agent.id;
                            let k = key.clone();
                            let aid = agent.id.clone();
                            row()
                                .id(SharedString::from(format!("controls-agent-{key}-{i}")))
                                .role(gpui::Role::Button)
                                .cursor_pointer()
                                .h(px(26.))
                                .px(px(9.))
                                .gap(px(6.))
                                .rounded(px(6.))
                                .bg(if active {
                                    t.c("control-on-tint")
                                } else {
                                    t.c("bg-subtle")
                                })
                                .border_1()
                                .border_color(if active {
                                    t.c("control-on")
                                } else {
                                    t.c("border-subtle")
                                })
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.send_controls_set_setting(k.clone(), json!(aid), cx);
                                }))
                                .child(agent_mark(&agent.id, 13., t))
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(t.c("shell-ink"))
                                        .child(agent.name.clone()),
                                )
                                .when(active, |r| {
                                    r.child(icon("Tick02Icon", 12., t.c("control-on")))
                                })
                        })),
                )
            })
    }

    fn render_controls_model_widget(
        &self,
        snap: &ControlsSnapshot,
        setting: &ControlSetting,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let key = setting.key.clone();
        let is_open = self.live_market.controls.open_model_key.as_deref() == Some(key.as_str());
        let (shown, is_empty) = format_model_choice_label(snap, &setting.value, t);
        let key_toggle = key.clone();
        let key_clear = key.clone();
        let key_none = key.clone();

        let current_prov = setting
            .value
            .as_object()
            .and_then(|o| Some((o.get("provider")?.as_str()?, o.get("model")?.as_str()?)));
        let current_agent = setting
            .value
            .as_object()
            .and_then(|o| Some((o.get("agent")?.as_str()?, o.get("model")?.as_str()?)));

        let trigger_bar = row()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .when(!is_empty && !setting.required, |el| {
                el.child(
                    button_base(
                        SharedString::from(format!("controls-model-clear-{key}")),
                        t.tr("Clear", "清除"),
                        None,
                        BtnVariant::Ghost,
                        BtnSize::Xs,
                        t,
                    )
                    .when(busy, |b| b.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.send_controls_set_setting(key_clear.clone(), Value::Null, cx);
                    })),
                )
            })
            .child(
                button_base(
                    SharedString::from(format!("controls-model-trigger-{key}")),
                    shown,
                    Some("ArrowDown01Icon"),
                    BtnVariant::Secondary,
                    BtnSize::Sm,
                    t,
                )
                .when(busy, |b| b.opacity(0.5))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.live_market.controls.open_model_key.as_deref()
                        == Some(key_toggle.as_str())
                    {
                        this.live_market.controls.open_model_key = None;
                    } else {
                        this.live_market.controls.open_model_key = Some(key_toggle.clone());
                        this.live_market.controls.open_select_key = None;
                        this.live_market.controls.open_agent_key = None;
                        this.live_market.controls.open_date_key = None;
                    }
                    cx.notify();
                })),
            );

        if !is_open {
            return col().items_end().child(trigger_bar);
        }

        let mut menu = card_surface(t).w(px(320.)).p(px(10.)).gap(px(8.)).child(
            row().child(
                button_base(
                    SharedString::from(format!("controls-model-none-{key}")),
                    t.tr("Not set", "未设置"),
                    if is_empty { Some("Tick02Icon") } else { None },
                    if is_empty {
                        BtnVariant::Primary
                    } else {
                        BtnVariant::Ghost
                    },
                    BtnSize::Xs,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.send_controls_set_setting(key_none.clone(), Value::Null, cx);
                })),
            ),
        );

        if !snap.model_providers.is_empty() {
            menu = menu.child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-faint"))
                    .child(t.tr("Model providers", "模型提供商")),
            );
            for (pi, prov) in snap.model_providers.iter().enumerate() {
                let mut grp = col().gap(px(4.)).child(
                    div()
                        .text_size(px(12.))
                        .font_weight(text_medium(&prov.name))
                        .text_color(t.c("shell-ink"))
                        .child(prov.name.clone()),
                );
                grp = grp.child(row().flex_wrap().gap(px(4.)).children(
                    prov.models.iter().enumerate().map(|(mi, model)| {
                        let active = current_prov == Some((prov.id.as_str(), model.id.as_str()));
                        let k = key.clone();
                        let pid = prov.id.clone();
                        let mid = model.id.clone();
                        button_base(
                            SharedString::from(format!("controls-mp-{key}-{pi}-{mi}")),
                            model.name.clone(),
                            if active { Some("Tick02Icon") } else { None },
                            if active {
                                BtnVariant::Primary
                            } else {
                                BtnVariant::Secondary
                            },
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.send_controls_set_setting(
                                k.clone(),
                                json!({ "provider": pid, "model": mid }),
                                cx,
                            );
                        }))
                    }),
                ));
                menu = menu.child(grp);
            }
        }

        if !snap.agent_models.is_empty() {
            menu = menu.child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-faint"))
                    .child(t.tr("Agents", "智能体")),
            );
            for (ai, agent) in snap.agent_models.iter().enumerate() {
                let mut grp = col().gap(px(4.)).child(
                    row()
                        .gap(px(6.))
                        .child(agent_mark(&agent.agent_id, 13., t))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(text_medium(&agent.name))
                                .text_color(t.c("shell-ink"))
                                .child(agent.name.clone()),
                        ),
                );
                grp = grp.child(row().flex_wrap().gap(px(4.)).children(
                    agent.models.iter().enumerate().map(|(mi, model)| {
                        let active =
                            current_agent == Some((agent.agent_id.as_str(), model.id.as_str()));
                        let k = key.clone();
                        let aid = agent.agent_id.clone();
                        let mid = model.id.clone();
                        button_base(
                            SharedString::from(format!("controls-am-{key}-{ai}-{mi}")),
                            model.name.clone(),
                            if active { Some("Tick02Icon") } else { None },
                            if active {
                                BtnVariant::Primary
                            } else {
                                BtnVariant::Secondary
                            },
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.send_controls_set_setting(
                                k.clone(),
                                json!({ "agent": aid, "model": mid }),
                                cx,
                            );
                        }))
                    }),
                ));
                menu = menu.child(grp);
            }
        }

        if snap.model_providers.is_empty() && snap.agent_models.is_empty() {
            menu = menu.child(
                div()
                    .text_size(px(12.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "No provider or agent models available yet.",
                        "暂无可选的模型提供商或智能体模型。",
                    )),
            );
        }

        col().items_end().gap(px(6.)).child(trigger_bar).child(menu)
    }

    fn render_controls_secret_widget(
        &self,
        setting: &ControlSetting,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let key = setting.key.clone();
        let editing_this =
            self.live_market.controls.secret_editing.as_deref() == Some(key.as_str());

        if !editing_this {
            let key_open = key.clone();
            let key_clear = key.clone();
            return row()
                .flex_wrap()
                .gap(px(6.))
                .child(status_pill(
                    t,
                    if setting.is_set {
                        t.tr("Set", "已设置")
                    } else {
                        t.tr("Not set", "未设置")
                    },
                    if setting.is_set {
                        PillTone::Ok
                    } else {
                        PillTone::Neutral
                    },
                ))
                .when(setting.is_set, |el| {
                    el.child(
                        button_base(
                            SharedString::from(format!("controls-secret-clear-{key}")),
                            t.tr("Clear", "清除"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Sm,
                            t,
                        )
                        .when(busy, |b| b.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.clear_controls_secret(key_clear.clone(), cx);
                        })),
                    )
                })
                .child(
                    button_base(
                        SharedString::from(format!("controls-secret-edit-{key}")),
                        if setting.is_set {
                            t.tr("Change…", "更改…")
                        } else {
                            t.tr("Set…", "设置…")
                        },
                        Some("Key01Icon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .when(busy, |b| b.opacity(0.5))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_controls_secret_editor(key_open.clone(), window, cx);
                    })),
                );
        }

        let key_submit = key.clone();
        let mut form = col().items_end().gap(px(6.));
        let mut bar = row().flex_wrap().gap(px(6.));
        if let Some(managed) = self.live_market.controls.secret_input.as_ref() {
            bar = bar.child(div().w(px(210.)).child(kettu_input(
                &managed.entity,
                None,
                false,
                30.,
                t,
            )));
        }
        bar = bar
            .child(
                button_base(
                    SharedString::from(format!("controls-secret-cancel-{key}")),
                    t.tr("Cancel", "取消"),
                    None,
                    BtnVariant::Ghost,
                    BtnSize::Sm,
                    t,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.clear_secret_input_buffer(window, cx);
                    cx.notify();
                })),
            )
            .child(
                button_base(
                    SharedString::from(format!("controls-secret-save-{key}")),
                    t.tr("Save", "保存"),
                    None,
                    BtnVariant::Primary,
                    BtnSize::Sm,
                    t,
                )
                .when(busy, |b| b.opacity(0.5))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.submit_controls_secret(key_submit.clone(), window, cx);
                })),
            );
        form = form.child(bar);
        if let Some(err) = &self.live_market.controls.secret_error {
            form = form.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("tone-red"))
                    .child(err.clone()),
            );
        }
        form
    }

    fn render_controls_guardrails_section(
        &self,
        guardrails: &ControlGuardrails,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_market.controls.is_mutating();
        let mut card = card_surface(t).overflow_hidden();
        let mut row_idx = 0usize;

        if guardrails.offer_limits {
            for (field, title, desc, presets) in [
                (
                    "sessionsAtOnce",
                    t.tr("Sessions at once", "同时运行的会话上限"),
                    t.tr(
                        "Maximum concurrent sessions this plugin may start.",
                        "此插件同时可启动的最大会话数。",
                    ),
                    &[1u32, 2, 3, 5, 10][..],
                ),
                (
                    "sessionsPerDay",
                    t.tr("Sessions per day", "每日启动会话上限"),
                    t.tr(
                        "Maximum sessions this plugin may start in 24 hours.",
                        "此插件 24 小时内最多可启动的会话数。",
                    ),
                    &[5u32, 10, 20, 50, 100][..],
                ),
            ] {
                let mut ctrl = col().items_end().gap(px(6.));
                let mut input_row = row().flex_wrap().gap(px(6.));
                if let Some(managed) = self.live_market.controls.limit_inputs.get(field) {
                    input_row = input_row.child(div().w(px(100.)).child(kettu_input(
                        &managed.entity,
                        None,
                        false,
                        30.,
                        t,
                    )));
                }
                input_row = input_row.child(
                    button_base(
                        SharedString::from(format!("controls-limit-clear-{field}")),
                        t.tr("No limit", "不限制"),
                        None,
                        BtnVariant::Ghost,
                        BtnSize::Sm,
                        t,
                    )
                    .when(busy, |b| b.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.send_controls_guardrail(json!({ field: Value::Null }), cx);
                    })),
                );
                ctrl = ctrl
                    .child(input_row)
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(4.))
                            .children(presets.iter().map(|&n| {
                                button_base(
                                    SharedString::from(format!("controls-limit-pre-{field}-{n}")),
                                    n.to_string(),
                                    None,
                                    BtnVariant::Ghost,
                                    BtnSize::Xs,
                                    t,
                                )
                                .when(busy, |b| b.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.send_controls_guardrail(json!({ field: n }), cx);
                                    },
                                ))
                            })),
                    );

                card = card.child(
                    row()
                        .w_full()
                        .px(px(14.))
                        .py(px(11.))
                        .justify_between()
                        .flex_wrap()
                        .gap(px(10.))
                        .when(row_idx > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .child(
                            col()
                                .flex_1()
                                .min_w(px(180.))
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .font_weight(text_medium(title))
                                        .text_color(t.c("shell-ink"))
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(t.c("shell-muted"))
                                        .child(desc),
                                ),
                        )
                        .child(ctrl),
                );
                row_idx += 1;
            }
        }

        if guardrails.offer_widest_mode {
            let menu_open = self.live_market.controls.widest_menu_open;
            let current = guardrails.widest_mode.as_str();
            let mode_ctrl = col()
                .items_end()
                .gap(px(6.))
                .child(
                    button_base(
                        "controls-widest-mode-trigger",
                        widest_mode_label(current, t),
                        Some("ArrowDown01Icon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .when(busy, |b| b.opacity(0.5))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_market.controls.widest_menu_open =
                            !this.live_market.controls.widest_menu_open;
                        cx.notify();
                    })),
                )
                .when(menu_open, |el| {
                    el.child(row().flex_wrap().gap(px(6.)).children(
                        guardrails.widest_modes.iter().enumerate().map(|(i, mode)| {
                            let active = mode == current;
                            let m = mode.clone();
                            let variant = if active {
                                BtnVariant::Primary
                            } else if mode == "full-access" {
                                BtnVariant::Danger
                            } else {
                                BtnVariant::Secondary
                            };
                            button_base(
                                SharedString::from(format!("controls-widest-opt-{i}")),
                                widest_mode_label(mode, t),
                                if active { Some("Tick02Icon") } else { None },
                                variant,
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.send_controls_guardrail(json!({ "widestMode": m }), cx);
                                },
                            ))
                        }),
                    ))
                });
            card = card.child(
                row()
                    .w_full()
                    .px(px(14.))
                    .py(px(11.))
                    .justify_between()
                    .flex_wrap()
                    .gap(px(10.))
                    .when(row_idx > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(
                        col()
                            .flex_1()
                            .min_w(px(180.))
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(text_medium(t.tr("Widest permission mode", "最高权限模式")))
                                    .text_color(t.c("shell-ink"))
                                    .child(t.tr("Widest permission mode", "最高权限模式")),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("shell-muted"))
                                    .child(t.tr(
                                        "Upper bound on permission freedom for sessions started by this plugin.",
                                        "限制此插件启动或修改会话时可获得的最高权限级别。",
                                    )),
                            ),
                    )
                    .child(mode_ctrl),
            );
            row_idx += 1;
        }

        if guardrails.offer_approves {
            let approves = guardrails.approves;
            card = card.child(
                row()
                    .w_full()
                    .px(px(14.))
                    .py(px(11.))
                    .justify_between()
                    .flex_wrap()
                    .gap(px(10.))
                    .when(row_idx > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(
                        col()
                            .flex_1()
                            .min_w(px(180.))
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(text_medium(t.tr("Approve by its rules", "按插件规则自动批准")))
                                    .text_color(t.c("shell-ink"))
                                    .child(t.tr("Approve by its rules", "按插件规则自动批准")),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("shell-muted"))
                                    .child(t.tr(
                                        "Allow this plugin's rule engine to approve matching permission requests.",
                                        "允许此插件根据自身规则自动同意匹配的权限请求。",
                                    )),
                            ),
                    )
                    .child(
                        toggle_switch("controls-approves-sw", approves, t)
                            .when(busy, |el| el.opacity(0.5))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.send_controls_guardrail(json!({ "approves": !approves }), cx);
                            })),
                    ),
            );
        }

        col()
            .w_full()
            .gap(px(8.))
            .child(section_heading(
                t.tr("Plugin controls", "插件安全控制"),
                None,
                t,
            ))
            .child(card)
            .when_some(self.live_market.controls.limit_error.as_ref(), |el, err| {
                el.child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("tone-red"))
                        .child(err.clone()),
                )
            })
    }

    fn render_controls_tool_agents_section(
        &self,
        snap: &ControlsSnapshot,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_market.controls.is_mutating();
        let editing = self.live_market.controls.agents_editing;

        let scope_label = match &snap.tool_agents {
            ControlToolAgents::All => t.tr("Every agent", "所有智能体").to_owned(),
            ControlToolAgents::List(list) if list.is_empty() => {
                t.tr("No agent", "不给任何智能体").to_owned()
            }
            ControlToolAgents::List(list) if list.len() == 1 => snap
                .available_agents
                .iter()
                .find(|a| a.id == list[0])
                .map_or_else(|| list[0].clone(), |a| a.name.clone()),
            ControlToolAgents::List(list) => {
                if t.zh {
                    format!("{} 个智能体", list.len())
                } else {
                    format!("{} agents", list.len())
                }
            }
        };

        let tools_summary = snap.tool_names.join(", ");
        let mut card = card_surface(t).p(px(14.)).gap(px(10.)).child(
            row()
                .w_full()
                .justify_between()
                .flex_wrap()
                .gap(px(10.))
                .child(
                    col()
                        .flex_1()
                        .min_w(px(180.))
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(text_medium(
                                    t.tr("Agents receiving tools", "作用智能体"),
                                ))
                                .text_color(t.c("shell-ink"))
                                .child(t.tr("Agents receiving tools", "作用智能体")),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-muted"))
                                .child(tools_summary),
                        ),
                )
                .child(
                    button_base(
                        "controls-agents-toggle",
                        if editing {
                            t.tr("Close", "收起").to_owned()
                        } else {
                            scope_label
                        },
                        Some("ArrowDown01Icon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.live_market.controls.agents_editing {
                            this.live_market.controls.agents_editing = false;
                            cx.notify();
                        } else {
                            this.begin_controls_agents_edit(cx);
                        }
                    })),
                ),
        );

        if editing {
            let all_on = self.live_market.controls.agents_all;
            let mut editor = col()
                .w_full()
                .pt(px(10.))
                .gap(px(10.))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(6.))
                        .child(
                            button_base(
                                "controls-agents-all",
                                t.tr("Every agent", "所有智能体"),
                                if all_on { Some("Tick02Icon") } else { None },
                                if all_on {
                                    BtnVariant::Primary
                                } else {
                                    BtnVariant::Secondary
                                },
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_market.controls.agents_all = true;
                                cx.notify();
                            })),
                        )
                        .child(
                            button_base(
                                "controls-agents-specific",
                                t.tr("Selected agents", "仅所选智能体"),
                                if !all_on { Some("Tick02Icon") } else { None },
                                if !all_on {
                                    BtnVariant::Primary
                                } else {
                                    BtnVariant::Secondary
                                },
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_market.controls.agents_all = false;
                                cx.notify();
                            })),
                        ),
                );

            if !all_on {
                editor = editor.child(row().flex_wrap().gap(px(6.)).children(
                    snap.available_agents.iter().enumerate().map(|(i, agent)| {
                        let picked = self
                            .live_market
                            .controls
                            .agents_selected
                            .contains(&agent.id);
                        let aid = agent.id.clone();
                        row()
                            .id(SharedString::from(format!("controls-agent-pick-{i}")))
                            .role(gpui::Role::CheckBox)
                            .cursor_pointer()
                            .h(px(28.))
                            .px(px(10.))
                            .gap(px(6.))
                            .rounded(px(7.))
                            .bg(if picked {
                                t.c("control-on-tint")
                            } else {
                                t.c("bg-subtle")
                            })
                            .border_1()
                            .border_color(if picked {
                                t.c("focus")
                            } else {
                                t.c("border-subtle")
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.live_market.controls.agents_selected.remove(&aid) {
                                    this.live_market
                                        .controls
                                        .agents_selected
                                        .insert(aid.clone());
                                }
                                cx.notify();
                            }))
                            .child(agent_mark(&agent.id, 14., t))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("shell-ink"))
                                    .child(agent.name.clone()),
                            )
                            .when(!agent.available, |el| {
                                el.child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(t.c("shell-faint"))
                                        .child(t.tr("offline", "不可用")),
                                )
                            })
                            .when(picked, |el| {
                                el.child(icon("Tick02Icon", 12., t.c("control-on")))
                            })
                    }),
                ));
            }

            editor = editor.child(
                row()
                    .w_full()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        button_base(
                            "controls-agents-cancel",
                            t.tr("Cancel", "取消"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.controls.agents_editing = false;
                            cx.notify();
                        })),
                    )
                    .child(
                        button_base(
                            "controls-agents-save",
                            t.tr("Save", "保存"),
                            None,
                            BtnVariant::Primary,
                            BtnSize::Sm,
                            t,
                        )
                        .when(busy, |b| b.opacity(0.5))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.save_controls_agents(cx);
                        })),
                    ),
            );
            card = card.child(editor);
        }

        col()
            .w_full()
            .gap(px(8.))
            .child(section_heading(
                t.tr("Tool agents", "作用智能体"),
                Some(snap.tool_names.len()),
                t,
            ))
            .child(card)
    }

    fn render_controls_listeners_section(
        &self,
        snap: &ControlsSnapshot,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_market.controls.is_mutating();
        let lan_on = snap.listen_lan;
        let pid = snap.plugin_id.clone();

        let mut card = card_surface(t).overflow_hidden();
        if snap.listeners.is_empty() {
            card = card.child(
                div()
                    .px(px(14.))
                    .py(px(11.))
                    .text_size(px(12.5))
                    .text_color(t.c("shell-muted"))
                    .child(if snap.enabled {
                        t.tr(
                            "No active listener addresses right now.",
                            "当前没有开启的监听地址。",
                        )
                    } else {
                        t.tr(
                            "Turn the plugin on to open its listeners.",
                            "启用插件后将开启监听地址。",
                        )
                    }),
            );
        } else {
            for (idx, listener) in snap.listeners.iter().enumerate() {
                let addr_copy = listener.copy_address.clone();
                let label = if listener.lan {
                    if t.zh {
                        format!("{}（局域网）", listener.name)
                    } else {
                        format!("{} (local network)", listener.name)
                    }
                } else {
                    listener.name.clone()
                };
                card = card.child(
                    row()
                        .w_full()
                        .px(px(14.))
                        .py(px(10.))
                        .justify_between()
                        .gap(px(8.))
                        .when(idx > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .font_weight(text_medium(&label))
                                        .text_color(t.c("shell-ink"))
                                        .child(label),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .font_family("JetBrains Mono")
                                        .text_size(px(11.5))
                                        .text_color(t.c("shell-muted"))
                                        .child(listener.display_address.clone()),
                                ),
                        )
                        .child(
                            button_base(
                                SharedString::from(format!("controls-listener-copy-{idx}")),
                                t.tr("Copy", "复制"),
                                Some("Copy01Icon"),
                                BtnVariant::Ghost,
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        addr_copy.clone(),
                                    ));
                                    this.notice(this.theme.tr("Copied address", "已复制地址"), cx);
                                },
                            )),
                        ),
                );
            }
        }

        card = card.child(
            row()
                .w_full()
                .px(px(14.))
                .py(px(11.))
                .justify_between()
                .gap(px(10.))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(text_medium(
                                    t.tr("Allow local network", "允许局域网访问"),
                                ))
                                .text_color(t.c("shell-ink"))
                                .child(t.tr("Allow local network", "允许局域网访问")),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr(
                                "Expose listener endpoints on your LAN instead of loopback only.",
                                "将监听地址开放给局域网设备，而不仅限于本机回环。",
                            )),
                        ),
                )
                .child(
                    toggle_switch("controls-listen-lan-sw", lan_on, t)
                        .when(busy, |el| el.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.send_controls_mutation(
                                MutationKind::SetListenLan,
                                json!({
                                    "action": "controls.setListenLan",
                                    "pluginId": pid,
                                    "open": !lan_on,
                                }),
                                cx,
                            );
                        })),
                ),
        );

        col()
            .w_full()
            .gap(px(8.))
            .child(section_heading(t.tr("Listeners", "本地监听"), None, t))
            .child(card)
    }

    fn render_controls_program_section(
        &self,
        snap: &ControlsSnapshot,
        prog: &ControlProgramStatus,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_market.controls.is_mutating();
        let pid = snap.plugin_id.clone();
        let (st_lbl, st_tone) = program_state_pill(&prog.state, t);
        let prog_name = prog
            .name
            .clone()
            .unwrap_or_else(|| t.tr("Bundled program", "内置程序").to_owned());
        let mode_note = if prog.start_mode == "auto" {
            t.tr("Starts automatically with this plugin.", "随插件自动启动。")
        } else {
            t.tr(
                "Starts on demand when the script calls it.",
                "由脚本按需启动。",
            )
        };

        let mut card = card_surface(t).p(px(14.)).gap(px(8.)).child(
            row()
                .w_full()
                .justify_between()
                .flex_wrap()
                .gap(px(8.))
                .child(
                    row()
                        .gap(px(8.))
                        .child(icon("ComputerTerminal01Icon", 15., t.c("shell-ink")))
                        .child(
                            col()
                                .gap(px(2.))
                                .child(
                                    row()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .text_size(px(13.))
                                                .font_weight(text_medium(&prog_name))
                                                .text_color(t.c("shell-ink"))
                                                .child(prog_name),
                                        )
                                        .when(snap.enabled, |el| {
                                            el.child(status_pill(t, st_lbl, st_tone))
                                        }),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(t.c("shell-muted"))
                                        .child(mode_note),
                                ),
                        ),
                )
                .when(prog.can_start_again, |el| {
                    el.child(
                        button_base(
                            "controls-program-restart",
                            t.tr("Start again", "重新启动"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .when(busy, |b| b.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.send_controls_mutation(
                                MutationKind::StartProgram,
                                json!({ "action": "controls.startProgram", "pluginId": pid }),
                                cx,
                            );
                        })),
                    )
                }),
        );

        if let Some(bar) = &prog.bar {
            let msg = if bar == "screen" {
                t.tr(
                    "Requires a desktop session with a display.",
                    "需要在带图形界面的桌面会话中运行。",
                )
            } else {
                t.tr(
                    "No binary is packaged for this operating system or architecture.",
                    "此插件未提供适配当前系统或架构的程序。",
                )
            };
            card = card.child(
                div()
                    .text_size(px(12.))
                    .text_color(t.c("tone-amber"))
                    .child(msg),
            );
        }

        if let Some(first_start) = &prog.first_start {
            let msg = if first_start == "refuses" {
                t.tr(
                    "macOS requires approving this unsigned app in System Settings before its first run.",
                    "首次运行时需在 macOS 系统设置中允许该未签名应用。",
                )
            } else {
                t.tr(
                    "macOS will ask for confirmation the first time this app opens.",
                    "首次打开时 macOS 会弹出一次系统确认。",
                )
            };
            card = card.child(
                div()
                    .text_size(px(12.))
                    .text_color(t.c("shell-muted"))
                    .child(msg),
            );
        }

        if let Some(prob) = &prog.problem {
            card = card.child(
                div()
                    .text_size(px(12.))
                    .text_color(t.c("tone-red"))
                    .child(prob.clone()),
            );
        }

        col()
            .w_full()
            .gap(px(8.))
            .child(section_heading(t.tr("Program", "插件程序"), None, t))
            .child(card)
    }

    fn render_controls_background_section(&self, snap: &ControlsSnapshot) -> Div {
        let t = self.theme;
        let Some(bg) = &snap.background else {
            return col();
        };

        let mut card = card_surface(t).overflow_hidden();
        let mut idx = 0usize;
        if bg.start {
            card = card.child(
                row()
                    .w_full()
                    .px(px(14.))
                    .py(px(10.))
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(t.c("shell-ink"))
                            .child(t.tr("Starts with Kettu", "随 Kettu 启动")),
                    )
                    .child(status_pill(
                        t,
                        if snap.enabled {
                            t.tr("Active", "已启用")
                        } else {
                            t.tr("Waiting", "未启用")
                        },
                        if snap.enabled {
                            PillTone::Ok
                        } else {
                            PillTone::Neutral
                        },
                    )),
            );
            idx += 1;
        }
        for sc in &bg.schedules {
            card = card.child(
                row()
                    .w_full()
                    .px(px(14.))
                    .py(px(10.))
                    .justify_between()
                    .gap(px(8.))
                    .when(idx > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(
                        row()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(t.c("shell-ink"))
                                    .child(format_interval_ms(sc.every_ms, t)),
                            )
                            .when(sc.name != "default", |el| {
                                el.child(status_pill(t, sc.name.clone(), PillTone::Neutral))
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("shell-muted"))
                            .child(if snap.enabled && sc.next_at > 0 {
                                format!("UTC {}", format_log_time(sc.next_at))
                            } else {
                                t.tr("Paused", "已暂停").to_owned()
                            }),
                    ),
            );
            idx += 1;
        }
        if !bg.shortcuts.is_empty() {
            card =
                card.child(
                    row()
                        .w_full()
                        .px(px(14.))
                        .py(px(10.))
                        .justify_between()
                        .flex_wrap()
                        .gap(px(8.))
                        .when(idx > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(t.c("shell-ink"))
                                .child(t.tr("Global shortcuts", "全局快捷键")),
                        )
                        .child(row().flex_wrap().gap(px(8.)).children(
                            bg.shortcuts.iter().map(|s| kbd_combo(t, &combo_to_caps(s))),
                        )),
                );
        }

        let head = row()
            .w_full()
            .justify_between()
            .flex_wrap()
            .gap(px(8.))
            .child(section_heading(
                t.tr("In the background", "后台运行"),
                None,
                t,
            ))
            .when_some(bg.last_woke_at, |el, ts| {
                el.child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("shell-faint"))
                        .child(if t.zh {
                            format!("上次唤醒 UTC {}", format_log_time(ts))
                        } else {
                            format!("Last woke UTC {}", format_log_time(ts))
                        }),
                )
            });

        col().w_full().gap(px(8.)).child(head).child(card)
    }

    fn render_controls_where_and_actions_section(
        &self,
        snap: &ControlsSnapshot,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_market.controls.is_action_busy();
        let mut wrap = col().w_full().gap(px(8.));

        if !snap.where_rows.is_empty() {
            wrap = wrap
                .child(section_heading(
                    t.tr("Where it shows up", "出现在哪"),
                    Some(snap.where_rows.len()),
                    t,
                ))
                .child(card_surface(t).overflow_hidden().children(
                    snap.where_rows.iter().enumerate().map(|(idx, item)| {
                        row()
                            .w_full()
                            .px(px(14.))
                            .py(px(9.))
                            .gap(px(10.))
                            .justify_between()
                            .when(idx > 0, |el| {
                                el.border_t_1().border_color(t.c("border-subtle"))
                            })
                            .child(
                                row()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(8.))
                                    .child(status_pill(
                                        t,
                                        where_kind_label(&item.kind, t),
                                        PillTone::Neutral,
                                    ))
                                    .child(
                                        col()
                                            .flex_1()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(13.))
                                                    .font_weight(text_medium(&item.title))
                                                    .text_color(t.c("shell-ink"))
                                                    .child(item.title.clone()),
                                            )
                                            .when(!item.note.is_empty(), |el| {
                                                el.child(
                                                    div()
                                                        .truncate()
                                                        .text_size(px(12.))
                                                        .text_color(t.c("shell-muted"))
                                                        .child(item.note.clone()),
                                                )
                                            }),
                                    ),
                            )
                    }),
                ));
        }

        if snap.enabled && snap.has_script && !snap.actions.is_empty() {
            wrap = wrap.child(row().flex_wrap().gap(px(8.)).children(
                snap.actions.iter().enumerate().map(|(i, act)| {
                    let aid = act.id.clone();
                    let title = act.title.clone();
                    button_base(
                        SharedString::from(format!("controls-run-action-{i}")),
                        act.title.clone(),
                        Some("FlashIcon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .when(busy, |b| b.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.request_controls_run_action(aid.clone(), title.clone(), cx);
                    }))
                }),
            ));
        }

        wrap
    }

    fn render_controls_needs_section(
        &self,
        snap: &ControlsSnapshot,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mut wrap = col().w_full().gap(px(10.));

        if !snap.requires.is_empty() {
            wrap = wrap
                .child(section_heading(
                    t.tr("Required plugins", "依赖的插件"),
                    Some(snap.requires.len()),
                    t,
                ))
                .child(card_surface(t).overflow_hidden().children(
                    snap.requires.iter().enumerate().map(|(idx, dep)| {
                        let (lbl, tone) = match dep.state.as_str() {
                            "installed" => (t.tr("Installed", "已安装"), PillTone::Ok),
                            "off" => (t.tr("Off", "已关闭"), PillTone::Warn),
                            _ => (t.tr("Missing", "缺失"), PillTone::Bad),
                        };
                        row()
                            .w_full()
                            .px(px(14.))
                            .py(px(9.))
                            .justify_between()
                            .when(idx > 0, |el| {
                                el.border_t_1().border_color(t.c("border-subtle"))
                            })
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(t.c("shell-ink"))
                                    .child(dep.plugin.clone()),
                            )
                            .child(status_pill(t, lbl, tone))
                    }),
                ));
        }

        if !snap.provides.is_empty() {
            wrap = wrap
                .child(section_heading(
                    t.tr("Offered functions", "对外提供的函数"),
                    Some(snap.provides.len()),
                    t,
                ))
                .child(card_surface(t).overflow_hidden().children(
                    snap.provides.iter().enumerate().map(|(idx, f)| {
                        col()
                            .w_full()
                            .px(px(14.))
                            .py(px(9.))
                            .gap(px(2.))
                            .when(idx > 0, |el| {
                                el.border_t_1().border_color(t.c("border-subtle"))
                            })
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(12.5))
                                    .text_color(t.c("shell-ink"))
                                    .child(f.name.clone()),
                            )
                            .when(!f.description.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(t.c("shell-muted"))
                                        .child(f.description.clone()),
                                )
                            })
                    }),
                ));
            if let Some(addr) = &snap.address {
                let addr_copy = addr.clone();
                wrap = wrap.child(
                    row()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-faint"))
                                .child(if t.zh {
                                    format!("调用地址：{addr}")
                                } else {
                                    format!("Plugin address: {addr}")
                                }),
                        )
                        .child(
                            button_base(
                                "controls-copy-address",
                                t.tr("Copy", "复制"),
                                Some("Copy01Icon"),
                                BtnVariant::Ghost,
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        addr_copy.clone(),
                                    ));
                                    this.notice(this.theme.tr("Copied address", "已复制地址"), cx);
                                },
                            )),
                        ),
                );
            }
        }

        wrap
    }

    fn render_controls_logs_section(&self, snap: &ControlsSnapshot, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let open = self.live_market.controls.logs_open;
        let level_filter = self.live_market.controls.log_level_filter;
        let source_filter = self.live_market.controls.log_source_filter;
        let busy = self.live_market.controls.is_logs_busy();

        let error_count = snap.logs.iter().filter(|e| e.level == "error").count();
        let filtered: Vec<_> = snap
            .logs
            .iter()
            .filter(|entry| {
                let lvl_ok = match level_filter {
                    LogLevelFilter::All => true,
                    LogLevelFilter::Warn => entry.level == "warn",
                    LogLevelFilter::Error => entry.level == "error",
                };
                let src_ok = match source_filter {
                    LogSourceFilter::All => true,
                    LogSourceFilter::Plugin => entry.source != "host",
                    LogSourceFilter::Host => entry.source == "host",
                };
                lvl_ok && src_ok
            })
            .collect();

        let count_lbl = if t.zh {
            format!("{} 条记录", snap.logs.len())
        } else {
            format!("{} entries", snap.logs.len())
        };
        let err_lbl = if t.zh {
            format!("{error_count} 条错误")
        } else {
            format!("{error_count} errors")
        };

        let header = row()
            .id("controls-logs-toggle")
            .role(gpui::Role::Button)
            .w_full()
            .px(px(14.))
            .py(px(11.))
            .justify_between()
            .flex_wrap()
            .gap(px(8.))
            .cursor_pointer()
            .hover(|s| s.bg(t.c("bg-hover")))
            .on_click(cx.listener(|this, _, _, cx| {
                let next = !this.live_market.controls.logs_open;
                this.live_market.controls.logs_open = next;
                if next {
                    this.request_controls_logs(cx);
                }
                cx.notify();
            }))
            .child(
                row()
                    .gap(px(8.))
                    .child(icon(
                        if open {
                            "ArrowDown01Icon"
                        } else {
                            "ArrowRight01Icon"
                        },
                        14.,
                        t.c("shell-muted"),
                    ))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(text_medium(t.tr("Recent output", "近期输出")))
                            .text_color(t.c("shell-ink"))
                            .child(t.tr("Recent output", "近期输出")),
                    )
                    .child(status_pill(t, count_lbl, PillTone::Neutral))
                    .when(error_count > 0, |el| {
                        el.child(status_pill(t, err_lbl, PillTone::Bad))
                    }),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("shell-faint"))
                    .child(if t.zh {
                        format!("内存保留最近 {} 条，密钥已脱敏", snap.logs_limit)
                    } else {
                        format!("Last {} entries in memory · redacted", snap.logs_limit)
                    }),
            );

        let mut card = card_surface(t).overflow_hidden().child(header);
        if open {
            let toolbar = row()
                .w_full()
                .px(px(14.))
                .py(px(8.))
                .justify_between()
                .flex_wrap()
                .gap(px(8.))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(4.))
                        .children(
                            [
                                (LogLevelFilter::All, t.tr("All", "全部")),
                                (LogLevelFilter::Warn, t.tr("Warnings", "警告")),
                                (LogLevelFilter::Error, t.tr("Errors", "错误")),
                            ]
                            .into_iter()
                            .enumerate()
                            .map(|(i, (f, lbl))| {
                                button_base(
                                    SharedString::from(format!("controls-log-lvl-{i}")),
                                    lbl,
                                    None,
                                    if level_filter == f {
                                        BtnVariant::Primary
                                    } else {
                                        BtnVariant::Ghost
                                    },
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.live_market.controls.log_level_filter = f;
                                        cx.notify();
                                    },
                                ))
                            }),
                        )
                        .children(
                            [
                                (LogSourceFilter::All, t.tr("All sources", "全部来源")),
                                (LogSourceFilter::Plugin, t.tr("Script", "脚本")),
                                (LogSourceFilter::Host, t.tr("Host", "宿主")),
                            ]
                            .into_iter()
                            .enumerate()
                            .map(|(i, (f, lbl))| {
                                button_base(
                                    SharedString::from(format!("controls-log-src-{i}")),
                                    lbl,
                                    None,
                                    if source_filter == f {
                                        BtnVariant::Secondary
                                    } else {
                                        BtnVariant::Ghost
                                    },
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.live_market.controls.log_source_filter = f;
                                        cx.notify();
                                    },
                                ))
                            }),
                        ),
                )
                .child(
                    row()
                        .gap(px(6.))
                        .child(
                            button_base(
                                "controls-logs-refresh",
                                "",
                                Some("RefreshIcon"),
                                BtnVariant::Ghost,
                                BtnSize::Xs,
                                t,
                            )
                            .when(busy, |b| b.opacity(0.5))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.request_controls_logs(cx);
                            })),
                        )
                        .child(
                            button_base(
                                "controls-logs-copy",
                                t.tr("Copy diagnostics", "复制诊断"),
                                Some("Copy01Icon"),
                                BtnVariant::Secondary,
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.copy_controls_diagnostics(cx);
                            })),
                        )
                        .child(
                            button_base(
                                "controls-logs-clear",
                                t.tr("Clear", "清空"),
                                None,
                                BtnVariant::Ghost,
                                BtnSize::Xs,
                                t,
                            )
                            .when(busy || snap.logs.is_empty(), |b| b.opacity(0.5))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.request_controls_clear_logs(cx);
                            })),
                        ),
                );

            let log_box = col()
                .w_full()
                .p(px(12.))
                .gap(px(4.))
                .bg(t.c("bg-code-block"))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .map(|el| {
                    if filtered.is_empty() {
                        el.child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-faint"))
                                .child(if snap.logs.is_empty() {
                                    t.tr("No runtime logs yet.", "暂无运行日志。")
                                } else {
                                    t.tr("No logs match this filter.", "当前筛选条件下没有日志。")
                                }),
                        )
                    } else {
                        el.children(filtered.into_iter().rev().take(60).rev().map(|entry| {
                            let (tag, color) = match entry.level.as_str() {
                                "error" => ("ERR", t.c("tone-red")),
                                "warn" => ("WARN", t.c("tone-amber")),
                                "debug" => ("DBG", t.c("shell-faint")),
                                _ => ("INFO", t.c("info")),
                            };
                            let src_tag = if entry.source == "host" {
                                "HOST"
                            } else {
                                "PROG"
                            };
                            row()
                                .w_full()
                                .items_start()
                                .gap(px(8.))
                                .font_family("JetBrains Mono")
                                .text_size(px(11.5))
                                .line_height(px(17.))
                                .child(
                                    div()
                                        .flex_none()
                                        .text_color(t.c("shell-faint"))
                                        .child(format_log_time(entry.at)),
                                )
                                .child(div().flex_none().text_color(color).child(tag))
                                .child(
                                    div()
                                        .flex_none()
                                        .text_color(t.c("shell-faint"))
                                        .child(src_tag),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_color(t.c("shell-ink"))
                                        .child(entry.text.clone()),
                                )
                        }))
                    }
                });

            card = card.child(toolbar).child(log_box);
        }

        col()
            .w_full()
            .gap(px(8.))
            .child(section_heading(
                t.tr("Runtime logs & diagnostics", "程序运行日志与诊断"),
                None,
                t,
            ))
            .child(card)
    }

    fn render_controls_activity_section(
        &self,
        snap: &ControlsSnapshot,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_market.controls.is_activity_busy();
        let confirm_clear = self.live_market.controls.clear_activity_confirm;
        let expanded = self.live_market.controls.expanded_activity_kind.as_deref();

        // Group activity entries by kind, matching upstream PluginActivitySection.
        let mut grouped: BTreeMap<String, Vec<&ControlActivityEntry>> = BTreeMap::new();
        for entry in &snap.activity {
            grouped.entry(entry.kind.clone()).or_default().push(entry);
        }

        let head = row()
            .w_full()
            .justify_between()
            .flex_wrap()
            .gap(px(8.))
            .child(section_heading(
                t.tr("What it did", "活动记录"),
                Some(snap.activity.len()),
                t,
            ))
            .child(
                row()
                    .gap(px(6.))
                    .child(
                        button_base(
                            "controls-activity-refresh",
                            "",
                            Some("RefreshIcon"),
                            BtnVariant::Ghost,
                            BtnSize::Xs,
                            t,
                        )
                        .when(busy, |b| b.opacity(0.5))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.request_controls_activity(cx);
                        })),
                    )
                    .when(!snap.activity.is_empty() && !confirm_clear, |el| {
                        el.child(
                            button_base(
                                "controls-activity-clear-open",
                                t.tr("Clear", "清空"),
                                None,
                                BtnVariant::Ghost,
                                BtnSize::Xs,
                                t,
                            )
                            .when(busy, |b| b.opacity(0.5))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_market.controls.clear_activity_confirm = true;
                                cx.notify();
                            })),
                        )
                    }),
            );

        let mut wrap = col().w_full().gap(px(8.)).child(head);

        // Upstream ConfirmDialog equivalent for clearing persistent activity history.
        if confirm_clear {
            wrap = wrap.child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.))
                    .p(px(12.))
                    .rounded(px(10.))
                    .bg(t.c("tone-amber-fill"))
                    .border_1()
                    .border_color(t.c("tone-amber-edge"))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-ink"))
                            .child(t.tr(
                                "Clear all recorded activity for this plugin?",
                                "确定清空此插件的所有活动记录？",
                            )),
                    )
                    .child(
                        row()
                            .gap(px(6.))
                            .child(
                                button_base(
                                    "controls-activity-clear-cancel",
                                    t.tr("Cancel", "取消"),
                                    None,
                                    BtnVariant::Ghost,
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.live_market.controls.clear_activity_confirm = false;
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                button_base(
                                    "controls-activity-clear-confirm",
                                    t.tr("Clear", "确认清空"),
                                    None,
                                    BtnVariant::Danger,
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.request_controls_clear_activity(cx);
                                    },
                                )),
                            ),
                    ),
            );
        }

        if grouped.is_empty() {
            wrap = wrap.child(
                card_surface(t).p(px(12.)).child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr(
                            "No recorded activity on this computer yet.",
                            "此电脑上暂无已记录的活动。",
                        )),
                ),
            );
        } else {
            let mut card = card_surface(t).overflow_hidden();
            for (idx, (kind, entries)) in grouped.into_iter().enumerate() {
                let total_calls: u64 = entries.iter().map(|e| e.count).sum();
                let total_sent: u64 = entries.iter().map(|e| e.sent).sum();
                let total_recv: u64 = entries.iter().map(|e| e.received).sum();
                let total_tokens: u64 = entries.iter().map(|e| e.tokens).sum();
                let is_open = expanded == Some(kind.as_str());
                let kind_toggle = kind.clone();

                let mut summary_parts = vec![if t.zh {
                    format!("{total_calls} 次")
                } else {
                    format!("{total_calls}x")
                }];
                if total_sent > 0 {
                    summary_parts.push(format!("↑ {}", format_bytes_short(total_sent)));
                }
                if total_recv > 0 {
                    summary_parts.push(format!("↓ {}", format_bytes_short(total_recv)));
                }
                if total_tokens > 0 {
                    summary_parts.push(format!("{total_tokens} tok"));
                }

                card = card.child(
                    col()
                        .w_full()
                        .when(idx > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .child(
                            row()
                                .id(SharedString::from(format!("controls-act-grp-{idx}")))
                                .role(gpui::Role::Button)
                                .w_full()
                                .px(px(14.))
                                .py(px(10.))
                                .justify_between()
                                .gap(px(8.))
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if this.live_market.controls.expanded_activity_kind.as_deref()
                                        == Some(kind_toggle.as_str())
                                    {
                                        this.live_market.controls.expanded_activity_kind = None;
                                    } else {
                                        this.live_market.controls.expanded_activity_kind =
                                            Some(kind_toggle.clone());
                                    }
                                    cx.notify();
                                }))
                                .child(
                                    row()
                                        .gap(px(8.))
                                        .child(icon(
                                            if is_open {
                                                "ArrowDown01Icon"
                                            } else {
                                                "ArrowRight01Icon"
                                            },
                                            13.,
                                            t.c("shell-muted"),
                                        ))
                                        .child(
                                            div()
                                                .text_size(px(13.))
                                                .font_weight(text_medium(activity_kind_label(
                                                    &kind, t,
                                                )))
                                                .text_color(t.c("shell-ink"))
                                                .child(activity_kind_label(&kind, t)),
                                        )
                                        .child(status_pill(
                                            t,
                                            entries.len().to_string(),
                                            PillTone::Neutral,
                                        )),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(t.c("shell-muted"))
                                        .child(summary_parts.join(" · ")),
                                ),
                        )
                        .when(is_open, |el| {
                            el.child(col().w_full().px(px(14.)).pb(px(10.)).gap(px(5.)).children(
                                entries.into_iter().take(20).map(|entry| {
                                    let target = if entry.target == "*" {
                                        t.tr("Others", "其他").to_owned()
                                    } else if entry.target.is_empty() {
                                        t.tr("(unnamed)", "（未命名）").to_owned()
                                    } else {
                                        entry.target.clone()
                                    };
                                    row()
                                        .w_full()
                                        .justify_between()
                                        .gap(px(10.))
                                        .px(px(10.))
                                        .py(px(6.))
                                        .rounded(px(6.))
                                        .bg(t.c("bg-subtle"))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .font_family("JetBrains Mono")
                                                .text_size(px(11.5))
                                                .text_color(t.c("shell-ink"))
                                                .child(target),
                                        )
                                        .child(
                                            div()
                                                .flex_none()
                                                .text_size(px(11.5))
                                                .text_color(t.c("shell-muted"))
                                                .child(
                                                    if entry.first_at > 0
                                                        && entry.first_at != entry.last_at
                                                    {
                                                        format!(
                                                            "{}x · {}–{}",
                                                            entry.count,
                                                            format_log_time(entry.first_at),
                                                            format_log_time(entry.last_at)
                                                        )
                                                    } else {
                                                        format!(
                                                            "{}x · {}",
                                                            entry.count,
                                                            format_log_time(entry.last_at)
                                                        )
                                                    },
                                                ),
                                        )
                                }),
                            ))
                        }),
                );
            }
            wrap = wrap.child(card);
        }

        wrap
    }

    fn render_controls_project_consents_section(
        &self,
        snap: &ControlsSnapshot,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_market.controls.is_project_consent_busy();
        let rev = snap.project_consents_revision;
        let open =
            self.live_market.controls.project_consents_open || !snap.project_consents.is_empty();

        let mut wrap = col().w_full().gap(px(8.)).child(
            row()
                .w_full()
                .justify_between()
                .child(section_heading(
                    t.tr("Project configuration", "项目配置授权"),
                    Some(snap.project_consents.len()),
                    t,
                ))
                .child(
                    button_base(
                        "controls-proj-consents-toggle",
                        if open {
                            t.tr("Hide", "收起")
                        } else {
                            t.tr("Show", "展开")
                        },
                        None,
                        BtnVariant::Ghost,
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_market.controls.project_consents_open =
                            !this.live_market.controls.project_consents_open;
                        cx.notify();
                    })),
                ),
        );

        if !open {
            return wrap;
        }

        if snap.project_consents.is_empty() {
            wrap = wrap.child(
                card_surface(t).p(px(12.)).child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr(
                            "No per-folder project configuration decisions recorded yet.",
                            "暂无已记录的项目目录配置授权决定。",
                        )),
                ),
            );
            return wrap;
        }

        let card = card_surface(t).overflow_hidden().children(
            snap.project_consents.iter().enumerate().map(|(idx, item)| {
                let (st_lbl, st_tone) = match item.status.as_str() {
                    "allowed" => (t.tr("Allowed", "已允许"), PillTone::Ok),
                    "mixed" => (t.tr("Mixed", "部分允许"), PillTone::Warn),
                    _ => (t.tr("Skipped", "已跳过"), PillTone::Neutral),
                };
                let handle_allow = item.handle.clone();
                let handle_reset = item.handle.clone();
                let can_allow = item.status != "allowed";
                let meta = if t.zh {
                    format!(
                        "{} · 允许 {} / 跳过 {}",
                        item.path_label, item.allowed_count, item.skipped_count
                    )
                } else {
                    format!(
                        "{} · {} allowed / {} skipped",
                        item.path_label, item.allowed_count, item.skipped_count
                    )
                };

                row()
                    .w_full()
                    .px(px(14.))
                    .py(px(10.))
                    .justify_between()
                    .flex_wrap()
                    .gap(px(10.))
                    .when(idx > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(
                        col()
                            .flex_1()
                            .min_w(px(180.))
                            .gap(px(3.))
                            .child(
                                row()
                                    .flex_wrap()
                                    .gap(px(6.))
                                    .child(icon("Folder01Icon", 14., t.c("shell-muted")))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(text_medium(&item.name))
                                            .text_color(t.c("shell-ink"))
                                            .child(item.name.clone()),
                                    )
                                    .child(status_pill(t, st_lbl, st_tone))
                                    .when(item.all, |el| {
                                        el.child(status_pill(
                                            t,
                                            t.tr("Always allow", "总是允许"),
                                            PillTone::Ok,
                                        ))
                                    })
                                    .when(item.has_mcp, |el| {
                                        el.child(status_pill(t, "MCP", PillTone::Info))
                                    })
                                    .children(
                                        item.harnesses
                                            .iter()
                                            .take(4)
                                            .map(|h| status_pill(t, h.clone(), PillTone::Neutral)),
                                    ),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(meta),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(6.))
                            .when(can_allow, |el| {
                                el.child(
                                    button_base(
                                        SharedString::from(format!("controls-pconf-allow-{idx}")),
                                        t.tr("Allow", "允许"),
                                        None,
                                        BtnVariant::Secondary,
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .when(busy, |b| b.opacity(0.5))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.request_controls_change_project_consent(
                                                true,
                                                handle_allow.clone(),
                                                rev,
                                                cx,
                                            );
                                        },
                                    )),
                                )
                            })
                            .child(
                                button_base(
                                    SharedString::from(format!("controls-pconf-reset-{idx}")),
                                    t.tr("Reset", "重置"),
                                    None,
                                    BtnVariant::Ghost,
                                    BtnSize::Xs,
                                    t,
                                )
                                .when(busy, |b| b.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.request_controls_change_project_consent(
                                            false,
                                            handle_reset.clone(),
                                            rev,
                                            cx,
                                        );
                                    },
                                )),
                            ),
                    )
            }),
        );

        wrap.child(card)
    }
}
