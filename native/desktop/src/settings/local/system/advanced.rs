use crate::{
    Workbench,
    settings::{
        ProxyMode,
        controls::{
            PillTone, card, first_group_head, ghost_btn, group_head, page_header, secondary_btn,
            segmented_enabled, setting_block_row, setting_row, status_pill, switch_btn,
        },
    },
    settings_live::system::network::{NetworkIssue, Proxy, Scope},
    ui::{Theme, col, row},
};
use gpui::{ClipboardItem, Context, Div, Entity, MouseButton, Window, div, prelude::*, px};
use gpui_component::input::{Input, InputState};
use serde_json::json;

pub(in crate::settings) fn advanced(
    this: &mut Workbench,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    if !this.is_remote_workspace() {
        this.load_network_preference(cx);
        this.ensure_network_inputs(window, cx);
        this.ensure_diagnostics(cx);
        this.watch_recording_clock(cx);
    }
    let draft_panel = if this.live.is_some() && !this.is_remote_workspace() {
        this.render_live_draft_report_panel(window, cx)
    } else {
        None
    };
    col()
        .child(page_header(
            t,
            t.setting("sections.advanced"),
            t.setting("pages.advanced"),
        ))
        .child(first_group_head(
            t,
            t.setting("advanced.groups.network"),
            None,
            None,
            None,
        ))
        .child(network_card(this, cx))
        .child(group_head(
            t,
            t.setting("advanced.groups.data"),
            None,
            None,
            None,
        ))
        .child(diagnostics_card(this, cx))
        .when_some(draft_panel, |el, panel| el.child(panel))
}

pub(crate) fn proxy_field(
    t: Theme,
    label: &'static str,
    field: &Entity<InputState>,
    narrow: bool,
    invalid: bool,
    disabled: bool,
) -> Div {
    let line = if narrow {
        col().gap(px(6.))
    } else {
        row().gap(px(12.)).justify_between()
    };
    line.child(
        div()
            .text_size(px(t.ui))
            .text_color(t.c("shell-ink"))
            .child(label),
    )
    .child(
        row()
            .when(!narrow, |el| el.w(px(336.)))
            .when(narrow, |el| el.w_full())
            .h(px(32.))
            .px(px(10.))
            .rounded(px(8.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c(if invalid { "danger" } else { "border-default" }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                Input::new(field)
                    .disabled(disabled)
                    .appearance(false)
                    .bordered(false)
                    .focus_bordered(false)
                    .px_0()
                    .py_0()
                    .w_full(),
            ),
    )
}

fn proxy_note(t: Theme, text: &str, scope: Scope, cx: &mut Context<Workbench>) -> Div {
    let base = div()
        .text_color(t.c("shell-muted"))
        .text_size(px(t.ui - 1.))
        .line_height(px(16.));
    let Some((before, tail)) = text.split_once("<link>") else {
        return base.child(text.to_owned());
    };
    let Some((link, after)) = tail.split_once("</link>") else {
        return base.child(text.to_owned());
    };
    let target = if scope == Scope::Global {
        "advanced-browser-proxy"
    } else {
        "advanced-proxy"
    };
    let style = gpui::HighlightStyle {
        color: Some(t.c("shell-muted")),
        ..Default::default()
    };
    base.child(
        div()
            .id(("proxy-jump", scope as usize))
            .cursor_pointer()
            .hover(|s| s.underline())
            .focusable()
            .tab_stop(true)
            .on_click(cx.listener(move |this, _, _, cx| this.flash_setting(target, cx)))
            .child(
                gpui::StyledText::new(format!("{before}{link}{after}"))
                    .with_highlights([(before.len()..before.len() + link.len(), style)]),
            ),
    )
}

fn proxy_description(
    t: Theme,
    scope: Scope,
    custom: bool,
    other: Option<&Proxy>,
    saved: Option<&Proxy>,
) -> String {
    let note = match scope {
        Scope::Global => match (custom, other) {
            (true, Some(Proxy::Direct)) => "advanced.proxy.applyToBrowser.overriddenDirect",
            (true, Some(Proxy::Custom { .. })) => "advanced.proxy.applyToBrowser.overriddenCustom",
            (true, _) => "advanced.proxy.applyToBrowser.description",
            (false, Some(Proxy::Direct)) => "advanced.proxy.browserOverriddenDirectNote",
            (false, Some(Proxy::Custom { .. })) => "advanced.proxy.browserOverriddenCustomNote",
            (false, _) => "advanced.proxy.browserFollowNote",
        },
        Scope::Browser => match (custom, saved) {
            (true, Some(Proxy::Custom { .. })) => "browser.proxy.customActiveNote",
            (true, _) => "browser.proxy.draftNote",
            (false, Some(Proxy::Direct)) => "browser.proxy.directNote",
            _ if other.is_some_and(Proxy::apply_to_browser) => {
                "browser.proxy.followGlobalCustomNote"
            }
            _ => "browser.proxy.followSystemNote",
        },
    };
    t.setting(note)
        .replace("{{url}}", other.map_or("", Proxy::endpoint))
}

fn network_card(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let state = this.settings.row_state();
    let mut group = card(t, false);
    for scope in Scope::ALL {
        let target = scope as usize;
        let browser = scope == Scope::Browser;
        let (id, title, desc) = if browser {
            (
                "advanced-browser-proxy",
                t.setting("browser.proxy.name"),
                t.setting("browser.proxy.description"),
            )
        } else {
            (
                "advanced-proxy",
                t.setting("advanced.proxy.name"),
                t.setting("advanced.proxy.description"),
            )
        };
        let net = &this.live_settings.system.network[target];
        let editor = &this.settings.proxy_editors[target];
        let other = this.live_settings.system.network[1 - target].saved.as_ref();
        let pending = net.pending.is_some();
        if net.saved.is_none() || this.is_remote_workspace() {
            let action = if net.issue.is_some() && !this.is_remote_workspace() {
                secondary_btn(
                    t,
                    ("proxy-retry", target),
                    t.tr("Retry", "重试"),
                    None,
                    cx,
                    move |this, _, cx| {
                        this.live_settings.system.network[target].issue = None;
                        this.load_network_preference(cx);
                        cx.notify();
                    },
                )
                .into_any_element()
            } else {
                div()
                    .text_color(t.c("shell-muted"))
                    .child(if this.is_remote_workspace() {
                        t.tr("Only on this computer", "仅适用于本机")
                    } else {
                        "…"
                    })
                    .into_any_element()
            };
            group = group.child(setting_row(
                t,
                id,
                state,
                !browser,
                title,
                Some(desc),
                action,
            ));
            continue;
        }
        let saved = net.saved.as_ref();
        let current = editor
            .mode
            .unwrap_or_else(|| saved.map_or(ProxyMode::System, Proxy::mode));
        let custom = current == ProxyMode::Custom;
        let choices: &[(ProxyMode, &str)] = if browser {
            &[
                (ProxyMode::System, t.setting("browser.proxy.follow")),
                (ProxyMode::Direct, t.setting("browser.proxy.direct")),
                (ProxyMode::Custom, t.setting("browser.proxy.custom")),
            ]
        } else {
            &[
                (
                    ProxyMode::System,
                    t.setting("advanced.proxy.useEnvironment"),
                ),
                (ProxyMode::Custom, t.setting("advanced.proxy.custom")),
            ]
        };
        let mode = segmented_enabled(
            t,
            if browser {
                "browser-proxy-mode"
            } else {
                "proxy-mode"
            },
            current,
            choices,
            !pending,
            cx,
            move |this, mode, window, cx| this.choose_network_mode(scope, mode, window, cx),
        );
        let issue = net.issue;
        let mut sub = col().gap(px(8.));
        if custom && let (Some(url), Some(bypass)) = (&editor.url, &editor.bypass) {
            sub = sub
                .child(proxy_field(
                    t,
                    t.setting(if browser {
                        "browser.proxy.url"
                    } else {
                        "advanced.proxy.url"
                    }),
                    url,
                    state.narrow,
                    issue.is_some(),
                    pending,
                ))
                .child(proxy_field(
                    t,
                    t.setting(if browser {
                        "browser.proxy.noProxyFor"
                    } else {
                        "advanced.proxy.noProxyFor"
                    }),
                    bypass,
                    state.narrow,
                    false,
                    pending,
                ));
        }
        let note = match issue {
            Some(NetworkIssue::Invalid) => Some(t.setting(if browser {
                "browser.proxy.invalid"
            } else {
                "advanced.proxy.invalid"
            })),
            Some(NetworkIssue::SocksCredentials) => Some(t.setting(if browser {
                "browser.proxy.socksCredentials"
            } else {
                "advanced.proxy.socksCredentials"
            })),
            Some(NetworkIssue::Failed) => {
                Some(t.tr("Could not save the proxy settings.", "无法保存代理设置。"))
            }
            Some(NetworkIssue::Unprotected) => Some(t.tr(
                "System encryption is required to save a proxy password.",
                "保存带密码的代理需要系统加密支持。",
            )),
            None if custom && net.authenticated() && this.live.is_some() => Some(t.tr(
                "Credentials are saved securely. Edit the URL to replace them.",
                "凭据已安全保存。修改地址可替换凭据。",
            )),
            None if custom && !browser && !matches!(saved, Some(Proxy::Custom { .. })) => {
                Some(t.setting("advanced.proxy.environmentNote"))
            }
            None => None,
        };
        if let Some(note) = note {
            sub = sub.child(
                div()
                    .text_color(t.c(if issue.is_some() {
                        "danger"
                    } else {
                        "shell-muted"
                    }))
                    .text_size(px(t.ui - 1.))
                    .child(note),
            );
        }
        let description = proxy_description(t, scope, custom, other, saved);
        let note = proxy_note(t, &description, scope, cx);
        if custom && !browser {
            let enabled = editor
                .apply_to_browser
                .unwrap_or_else(|| saved.is_some_and(Proxy::apply_to_browser));
            sub = sub.child(
                row()
                    .gap(px(16.))
                    .justify_between()
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(3.))
                            .child(
                                div()
                                    .text_size(px(t.ui))
                                    .child(t.setting("advanced.proxy.applyToBrowser.name")),
                            )
                            .child(note),
                    )
                    .child(switch_btn(
                        t,
                        "apply-proxy-to-browser",
                        enabled,
                        pending,
                        cx,
                        move |this, _, cx| this.set_apply_to_browser(!enabled, cx),
                    )),
            );
        } else {
            sub = sub.child(note);
        }
        if browser && this.live.is_some() {
            sub=sub.child(div().text_size(px(t.ui-1.)).text_color(t.c("shell-muted")).child(t.tr("This build saves the preference for the built-in browser. The system browser is unaffected.","此版本仅保存内置浏览器偏好，不影响系统浏览器。")));
        }
        // The block header stays side by side on Electron's 640px window. Keep
        // enough space for the text column when the font or UI scale increases.
        let mut header = state;
        header.narrow = this.settings.body_width < 376. * (t.ui / 13.);
        group = group.child(
            setting_block_row(
                t,
                (id, header, !browser),
                (title, Some(desc)),
                Some(mode.into_any_element()),
                sub,
            )
            .when(!header.narrow, |el| {
                el.pt(px(if browser { 12. } else { 14. }))
            }),
        );
    }
    group
}

fn show_in_files(t: Theme) -> String {
    let name = if cfg!(target_os = "macos") {
        t.tr("Finder", "访达")
    } else if cfg!(windows) {
        t.tr("Explorer", "资源管理器")
    } else {
        t.tr("Files", "文件管理器")
    };
    t.setting("advanced.dataFolder.show")
        .replace("{{name}}", name)
}

fn diagnostics_card(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let state = this.settings.row_state();
    let diag = &this.live_settings.system.diagnostics;
    let status = diag.status.as_ref();
    let busy = diag.pending.is_some();
    let failed = diag.failed;
    let logs = status.and_then(|s| s.folder.as_ref());
    let recording = status.is_some_and(|s| s.recording_until != 0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let verbose = status.map_or(0, |s| s.verbose_until);
    let debug = status.and_then(|s| s.inspector_port);
    let mut result = card(t, false);
    let draft_busy = this
        .live_settings
        .agents_extra
        .controls
        .draft_report_token
        .is_some();
    let actions = row()
        .flex_wrap()
        .gap(px(6.))
        .when(failed, |el| {
            el.child(ghost_btn(
                t,
                "diagnostics-retry",
                t.tr("Retry", "重试"),
                cx,
                |this, _, cx| {
                    this.request_diagnostics("status", json!({}), cx);
                },
            ))
        })
        .when(this.live.is_some() && !this.is_remote_workspace(), |el| {
            el.child(
                ghost_btn(
                    t,
                    "diagnostics-draft-report",
                    if draft_busy {
                        t.tr("Drafting…", "起草中…")
                    } else {
                        t.tr("Draft with agent", "智能体起草")
                    },
                    cx,
                    move |this, window, cx| {
                        if !draft_busy {
                            this.open_live_draft_report(None, None, None, None, None, window, cx);
                        }
                    },
                )
                .when(draft_busy, |b| b.opacity(0.5)),
            )
        })
        .child(
            crate::ui::test_target(row(), "diagnostics-report").child(secondary_btn(
                t,
                "diagnostics-report",
                t.setting("advanced.report.open"),
                None,
                cx,
                |this, window, cx| {
                    this.show_problem_report(false, window, cx);
                },
            )),
        );
    result = result.child(setting_row(
        t,
        "advanced-report",
        state,
        true,
        t.setting("advanced.report.name"),
        Some(t.setting("advanced.report.description")),
        actions,
    ));
    let mut logs_buttons = row().flex_wrap().gap(px(6.));
    if let Some(path) = logs {
        let folder = path.clone();
        let text = path.to_string_lossy().into_owned();
        logs_buttons = logs_buttons
            .child(secondary_btn(
                t,
                "diagnostics-logs",
                &show_in_files(t),
                Some("Folder01Icon"),
                cx,
                move |_, _, cx| cx.open_with_system(&folder),
            ))
            .child(secondary_btn(
                t,
                "diagnostics-copy-path",
                t.setting("advanced.dataFolder.copy"),
                Some("Copy01Icon"),
                cx,
                move |this, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                    this.notice(t.tr("Path copied.", "已复制路径。"), cx);
                },
            ));
    } else if busy {
        logs_buttons = logs_buttons.child("…");
    } else if this.live.is_some() {
        logs_buttons = logs_buttons.child(status_pill(
            t,
            PillTone::Neutral,
            t.tr("Unavailable", "暂不可用"),
        ));
    }
    result = result.child(setting_row(
        t,
        "advanced-logs",
        state,
        false,
        t.setting("advanced.logs.name"),
        Some(t.setting("advanced.logs.description")),
        logs_buttons,
    ));
    let mut record = row().gap(px(8.));
    if recording && let Some(status) = status {
        let elapsed =
            (30 * 60 * 1000u64).saturating_sub(status.recording_until.saturating_sub(now)) / 1000;
        record = record.child(
            div()
                .text_size(px(t.ui - 1.))
                .text_color(t.c("shell-muted"))
                .child(format!("{}:{:02}", elapsed / 60, elapsed % 60)),
        );
    }
    let record = record.child(
        secondary_btn(
            t,
            "diagnostics-record",
            if recording {
                t.setting("advanced.record.stop")
            } else {
                t.setting("advanced.record.start")
            },
            None,
            cx,
            move |this, _, cx| {
                this.request_diagnostics(if recording { "stop" } else { "start" }, json!({}), cx)
            },
        )
        .when(busy, |el| el.opacity(0.6).cursor_default()),
    );
    result = result.child(setting_row(
        t,
        "advanced-record-steps",
        state,
        false,
        t.setting("advanced.record.name"),
        Some(t.setting("advanced.record.description")),
        record,
    ));
    let mut details = row().gap(px(8.));
    if verbose > now {
        let remaining = (verbose - now).div_ceil(3_600_000);
        let text = if !t.zh && remaining == 1 {
            t.setting("advanced.detailedRecords.left_one")
        } else {
            t.setting("advanced.detailedRecords.left_other")
        };
        details = details.child(
            div()
                .text_color(t.c("shell-muted"))
                .text_size(px(t.ui - 1.))
                .child(text.replace("{{count}}", &remaining.to_string())),
        );
    } else if !recording {
        details = details.child(ghost_btn(
            t,
            "diagnostics-delete",
            t.setting("advanced.detailedRecords.delete"),
            cx,
            |this, _, cx| this.request_diagnostics("delete", json!({}), cx),
        ));
    }
    details = details.child(switch_btn(
        t,
        "sw-diagnostics",
        verbose > now,
        busy,
        cx,
        move |this, _, cx| this.request_diagnostics("details", json!({"enabled":verbose<=now}), cx),
    ));
    result=result.child(setting_row(t,"advanced-diagnostics",state,false,t.setting("advanced.detailedRecords.name"),
        Some(t.tr("Also records action names and timing for troubleshooting. Turns off after 24 hours. Messages and credentials stay out of the logs.",
        "额外记录排障所需的操作名称和耗时，24 小时后自动关闭。日志不含对话内容和凭据。")),details));

    let button = if diag.restarting {
        t.setting("advanced.debugMode.restarting")
    } else if debug.is_some() {
        t.setting("advanced.debugMode.restartNormally")
    } else {
        t.setting("advanced.debugMode.restart")
    };
    let control = row()
        .flex_wrap()
        .gap(px(8.))
        .when(debug.is_some() || this.is_remote_workspace(), |el| {
            el.child(status_pill(
                t,
                if debug.is_some() {
                    PillTone::Success
                } else {
                    PillTone::Neutral
                },
                if debug.is_some() {
                    t.setting("advanced.debugMode.on")
                } else {
                    t.setting("advanced.debugMode.off")
                },
            ))
        })
        .child(
            secondary_btn(
                t,
                "diagnostics-restart",
                button,
                None,
                cx,
                |this, window, cx| this.confirm_debug_restart(window, cx),
            )
            .when(busy || diag.restarting, |el| {
                el.opacity(0.6).cursor_default()
            }),
        );
    let title = t.setting("advanced.debugMode.name");
    let result = if let Some(port) = debug {
        let address = format!("127.0.0.1:{port}");
        let endpoint = row()
            .gap(px(8.))
            .justify_between()
            .child(
                div()
                    .text_color(t.c("shell-muted"))
                    .child(format!("gpui-live · {address}")),
            )
            .child(ghost_btn(
                t,
                "copy-inspector-port",
                &t.setting("advanced.debugMode.copy")
                    .replace("{{name}}", "gpui-live"),
                cx,
                move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(address.clone())),
            ));
        result.child(setting_block_row(
            t,
            ("advanced-debug-mode", state, false),
            (title, Some(t.setting("advanced.debugMode.descriptionOn"))),
            Some(control.into_any_element()),
            endpoint,
        ))
    } else {
        result.child(setting_row(
            t,
            "advanced-debug-mode",
            state,
            false,
            title,
            Some(if status.is_some_and(|s| s.debug_failed) {
                t.setting("advanced.debugMode.cdpFailed")
            } else {
                t.setting("advanced.debugMode.description")
            }),
            control,
        ))
    };
    result.when(!this.is_remote_workspace(), |el| {
        let disabled = busy || diag.restarting || this.live.is_none() || !this.services_ready();
        el.child(setting_row(
            t,
            "advanced-restart",
            state,
            false,
            t.setting("advanced.restart.name"),
            Some(t.tr(
                "Quit and start Oinas again. Save open files and drafts before restarting.",
                "退出并重新启动 Oinas。请先保存打开的文件和草稿。",
            )),
            secondary_btn(
                t,
                "advanced-restart-button",
                if diag.restarting {
                    t.setting("advanced.debugMode.restarting")
                } else {
                    t.setting("advanced.restart.button")
                },
                None,
                cx,
                move |this, window, cx| {
                    if !disabled {
                        this.request_settings_restart(window, cx);
                    }
                },
            )
            .when(disabled, |el| {
                el.opacity(0.45).cursor_default().tab_stop(false)
            }),
        ))
    })
}
