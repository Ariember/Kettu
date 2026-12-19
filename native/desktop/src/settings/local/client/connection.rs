//! Desktop extension profiles and the Chrome connection test.
use super::*;
use crate::{
    settings::controls::{PillTone, primary_btn, secondary_btn_small, status_pill},
    settings_live::browser::{Action, Connection, DEBUG_URL, Issue, Problem, Snapshot},
    ui::test_target,
};

fn send(app: &Workbench, action: Action, label: &str, cx: &mut Context<Workbench>) -> Div {
    let t = app.theme;
    let state = &app.live_settings.browser_connection;
    let disabled = app.live.is_none()
        || app.is_remote_workspace()
        || !app.services_ready()
        || state.pending().is_some()
        || state.failed && action != Action::Status;
    let click = move |this: &mut Workbench, _: &mut gpui::Window, cx: &mut Context<Workbench>| {
        if !disabled {
            this.request_browser_connection(action, cx)
        }
    };
    let (id, i) = match action {
        Action::Status => ("browser-check", 0),
        Action::Test => ("browser-test", 0),
        Action::Register => ("browser-register", 0),
        Action::Ping(i) => ("browser-ping", i),
        Action::Prefer(i) => ("browser-prefer", i),
        Action::Disconnect => ("browser-disconnect", 0),
        Action::Update(_) => ("browser-extension-update", 0),
    };
    let button = if action == Action::Test {
        primary_btn(t, (id, i), label, None, cx, click)
    } else {
        secondary_btn(t, (id, i), label, None, cx, click)
    }
    .when(disabled, |el| el.opacity(0.5).cursor_default());
    test_target(div(), &format!("{id}-{i}")).child(button)
}

fn summary(t: Theme, state: &Connection, testing: bool) -> String {
    if testing {
        return t.setting("browser.engine.testing").into();
    }
    if let Some(problem) = state.problem {
        return t
            .setting(match problem {
                Problem::NoPort => "browser.engine.errors.notConnected",
                Problem::NotAllowed => "browser.engine.errors.connectionClosed",
                Problem::Timeout => "browser.engine.errors.authTimeout",
                Problem::ConnectionFailed => "browser.engine.errors.connectFailed",
            })
            .into();
    }
    let Some(port) = state.port else {
        return t.setting("browser.engine.notReadySummary").into();
    };
    let format = if state.connected {
        t.setting("browser.engine.connectedSummary")
    } else {
        t.setting("browser.engine.readySummary")
    };
    format
        .replace("{{browser}}", state.browser.as_deref().unwrap_or("Chrome"))
        .replace("{{version}}", state.version.as_deref().unwrap_or_default())
        .replace("{{port}}", &port.to_string())
}

fn step(
    t: Theme,
    n: &'static str,
    title: &'static str,
    description: &'static str,
    action: Div,
) -> Div {
    row()
        .items_start()
        .gap(px(11.))
        .child(
            row()
                .size(px(20.))
                .mt(px(1.))
                .flex_none()
                .justify_center()
                .rounded(px(999.))
                .bg(t.c("primary-from"))
                .text_size(px(t.ui - 1.5))
                .text_color(t.c("primary-foreground"))
                .font_weight(FontWeight::SEMIBOLD)
                .child(n),
        )
        .child(
            col()
                .min_w_0()
                .flex_1()
                .text_size(px(t.ui))
                .line_height(px(19.))
                .text_color(t.c("shell-ink"))
                .child(div().font_weight(FontWeight::MEDIUM).child(title))
                .child(
                    div()
                        .mt(px(2.))
                        .text_color(t.c("shell-muted"))
                        .text_size(px(t.ui - 1.))
                        .line_height(px(17.))
                        .child(description),
                )
                .child(action),
        )
}

fn direct(this: &Workbench, cx: &mut Context<Workbench>) -> Stateful<Div> {
    let t = this.theme;
    let rows = this.settings.row_state();
    let state = &this.live_settings.browser_connection;
    let conn = &state.snapshot.direct;
    let testing = state.pending() == Some(Action::Test);
    let copied = state.copied;
    let url = row()
        .min_w_0()
        .gap(px(8.))
        .mt(px(8.))
        .pl(px(10.))
        .pr(px(8.))
        .py(px(5.))
        .rounded(px(8.))
        .bg(t.c("bg-sidebar"))
        .border(px(1.))
        .border_color(t.c("border-subtle"))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .font_family("JetBrains Mono")
                .text_size(px(t.ui - 1.))
                .truncate()
                .child(DEBUG_URL),
        )
        .child(secondary_btn_small(
            t,
            "browser-copy-url",
            if copied {
                t.setting("browser.engine.copied")
            } else {
                t.setting("browser.engine.copyUrl")
            },
            Some(if copied { "Tick02Icon" } else { "Copy01Icon" }),
            cx,
            |this, _, cx| this.copy_browser_debug_url(cx),
        ));
    let first = step(
        t,
        "1",
        t.setting("browser.engine.step1Title"),
        t.setting("browser.engine.step1Body"),
        url,
    );
    let mut buttons = row().gap(px(6.)).flex_wrap().child(send(
        this,
        Action::Test,
        if testing {
            t.setting("browser.engine.testing")
        } else {
            t.setting("browser.engine.testConnection")
        },
        cx,
    ));
    if conn.connected {
        buttons = buttons.child(send(
            this,
            Action::Disconnect,
            t.setting("browser.engine.disconnect"),
            cx,
        ))
    }
    let second = if rows.narrow {
        step(
            t,
            "2",
            t.setting("browser.engine.step2Title"),
            t.setting("browser.engine.step2Body"),
            buttons.mt(px(8.)),
        )
    } else {
        row()
            .items_start()
            .gap(px(11.))
            .child(div().min_w_0().flex_1().child(step(
                t,
                "2",
                t.setting("browser.engine.step2Title"),
                t.setting("browser.engine.step2Body"),
                div(),
            )))
            .child(buttons.flex_none())
    };
    let ink = if conn.connected {
        t.c("success")
    } else {
        t.c("shell-muted")
    };
    let banner = row()
        .px(px(16.))
        .py(px(10.))
        .gap(px(10.))
        .bg(if conn.connected {
            t.c("success-tint")
        } else {
            t.c("bg-sidebar")
        })
        .border_t(px(1.))
        .border_color(t.c("border-subtle"))
        .text_size(px(t.ui - 1.))
        .line_height(px(18.))
        .text_color(ink)
        .child(
            row()
                .min_w_0()
                .flex_1()
                .items_start()
                .gap(px(8.))
                .child(div().pt(px(2.)).flex_none().child(icon(
                    if conn.connected {
                        "CheckmarkCircle02Icon"
                    } else {
                        "InformationCircleIcon"
                    },
                    15.,
                    ink,
                )))
                .child(div().flex_1().min_w_0().child(summary(t, conn, testing))),
        )
        .child(send(
            this,
            Action::Status,
            t.setting("browser.engine.recheck"),
            cx,
        ));
    let block = col()
        .id("external-connection")
        .child(
            col()
                .gap(px(12.))
                .py(px(14.))
                .px(px(16.))
                .child(first)
                .child(second),
        )
        .child(banner);
    rows.apply(
        block,
        "external-connection",
        t,
        false,
        t.setting("browser.engine.connectionName"),
    )
}

fn connector(this: &Workbench, data: &Snapshot, cx: &mut Context<Workbench>) -> Stateful<Div> {
    let t = this.theme;
    let busy = this.live_settings.browser_connection.pending() == Some(Action::Register);
    let ready = data.registered;
    let name = if ready {
        t.setting("browser.engine.nativeHostReady")
    } else {
        t.setting("browser.engine.nativeHostMissing")
    };
    let hint = match data.issue {
        Some(Issue::Occupied) => t.tr(
            "Another copy of Kettu is using the connector. Close it and try again.",
            "另一个 Kettu 实例正在使用连接器，请关闭后重试。",
        ),
        Some(Issue::Registration) => t.tr(
            "Registration failed. Check the desktop installation and permissions.",
            "注册失败，请检查桌面应用安装和写入权限。",
        ),
        Some(Issue::Profile) => t.tr(
            "Could not read the saved browser connection.",
            "无法读取已保存的浏览器连接。",
        ),
        None => t.setting("browser.engine.extensionNotConnected"),
    };
    let (action, label) = if ready {
        (Action::Status, t.setting("browser.engine.recheck"))
    } else {
        (
            Action::Register,
            if busy {
                t.setting("browser.engine.registeringHost")
            } else {
                t.setting("browser.engine.registerHost")
            },
        )
    };
    browser_item(
        this,
        ("external-connection", false),
        if ready {
            "CheckmarkCircle02Icon"
        } else {
            "InformationCircleIcon"
        },
        name,
        hint,
        send(this, action, label, cx),
    )
}

fn browser_row(
    this: &Workbench,
    name: String,
    detail: String,
    live: bool,
    preferred: bool,
    controls: Div,
) -> Div {
    let t = this.theme;
    let narrow = this.settings.row_state().narrow;
    let label = row()
        .gap(px(12.))
        .min_w_0()
        .when(!narrow, |el| el.flex_1())
        .child(row().size(px(24.)).flex_none().justify_center().child(icon(
            "BrowserIcon",
            20.,
            t.c("shell-muted"),
        )))
        .child(
            col()
                .min_w_0()
                .flex_1()
                .child(
                    row()
                        .min_w_0()
                        .gap(px(6.))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .text_size(px(t.ui))
                                .line_height(px(20.))
                                .text_color(t.c("shell-strong"))
                                .child(name),
                        )
                        .when(preferred, |el| {
                            el.child(status_pill(
                                t,
                                PillTone::Accent,
                                t.setting("browser.engine.defaultExternalTarget"),
                            ))
                        }),
                )
                .child(
                    row()
                        .min_w_0()
                        .gap(px(6.))
                        .child(
                            div()
                                .size(px(7.))
                                .flex_none()
                                .rounded(px(999.))
                                .bg(if live {
                                    t.c("success")
                                } else {
                                    t.c("shell-faint")
                                }),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(t.ui - 1.))
                                .line_height(px(16.))
                                .text_color(t.c("shell-muted"))
                                .child(detail),
                        ),
                ),
        );
    let body = if narrow {
        col().gap(px(10.)).px(px(14.)).py(px(12.))
    } else {
        row()
            .min_h(px(60.))
            .gap(px(12.))
            .pl(px(16.))
            .pr(px(12.))
            .py(px(10.))
    };
    body.child(label).child(controls)
}

fn profiles(this: &Workbench, cx: &mut Context<Workbench>) -> Stateful<Div> {
    let t = this.theme;
    let state = &this.live_settings.browser_connection;
    let data = &state.snapshot;
    let mut group = col().id("external-connection");
    for (index, profile) in data.profiles.iter().enumerate() {
        let mut desc = t
            .setting("browser.engine.extensionConnectedIdleMeta")
            .replace("{{version}}", &profile.extension);
        let message = data
            .ping
            .as_ref()
            .filter(|ping| ping.index == index)
            .map(|ping| match ping.latency {
                Some(ms) => t
                    .setting("browser.engine.pingOk")
                    .replace("{{ms}}", &ms.to_string()),
                None => t.setting("browser.engine.pingFailed").to_owned(),
            });
        if let Some(text) = message.as_ref() {
            desc.push_str(" · ");
            desc.push_str(text)
        }
        let mut buttons = row().gap(px(6.)).flex_wrap();
        if let Some(updates) = data.updates.as_ref()
            && let Some(version) = updates.offer()
            && let Some(target) = updates.target_for(index)
        {
            let label = t
                .setting("browser.engine.inlineUpdateTo")
                .replace("{{version}}", version);
            buttons = buttons.child(
                test_target(div(), &format!("browser-release-{index}")).child(
                    ghost_btn(
                        t,
                        ("browser-release", index),
                        &label,
                        cx,
                        move |this, window, cx| this.open_browser_update(Some(target), window, cx),
                    )
                    .text_color(t.c("control-on")),
                ),
            );
        }
        if !profile.preferred {
            buttons = buttons.child(send(
                this,
                Action::Prefer(index),
                t.setting("browser.engine.setDefault"),
                cx,
            ));
        }
        let label = if state.pending() == Some(Action::Ping(index)) {
            t.setting("browser.engine.testing")
        } else {
            message
                .as_deref()
                .unwrap_or_else(|| t.setting("browser.engine.ping"))
        };
        buttons = buttons.child(send(this, Action::Ping(index), label, cx));
        let line = browser_row(
            this,
            format!("{} · {}", profile.browser, profile.name),
            desc,
            true,
            profile.preferred,
            buttons,
        );
        group = group.child(line.when(index > 0, |el| {
            el.border_t(px(0.5)).border_color(t.c("border-subtle"))
        }));
    }
    this.settings.row_state().apply(
        group,
        "external-connection",
        t,
        false,
        t.setting("browser.engine.connectionName"),
    )
}

pub(super) fn rows(this: &Workbench, mut card: Div, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let state = &this.live_settings.browser_connection;
    let auto = this.settings.browser.default_engine == Engine::Autoconnect;
    let data = &state.snapshot;
    if state.failed {
        return card
            .child(browser_item(
                this,
                ("external-connection", false),
                "InformationCircleIcon",
                t.setting("browser.engine.connectionName"),
                t.tr(
                    "Could not load the local browser connection.",
                    "无法读取本机浏览器连接。",
                ),
                send(
                    this,
                    Action::Status,
                    t.setting("browser.engine.recheck"),
                    cx,
                ),
            ))
            .child(extension_download(this, cx));
    }
    if auto {
        card = card.child(direct(this, cx))
    } else if data.profiles.is_empty() {
        card = card
            .child(extension_download(this, cx))
            .child(connector(this, data, cx))
    } else {
        card = card.child(profiles(this, cx))
    }
    for browser in data
        .installed
        .iter()
        .filter(|browser| auto || !browser.represented)
    {
        let live = auto && browser.ready;
        let label = if live {
            t.setting("browser.engine.portReady")
        } else if auto {
            t.setting("browser.engine.installed")
        } else {
            t.setting("browser.engine.notOpen")
        };
        let hint = if auto {
            label
        } else if browser.registered {
            t.setting("browser.engine.registeredWaiting")
        } else {
            t.setting("browser.engine.notRegisteredWaiting")
        };
        let pill = row()
            .flex_none()
            .px(px(9.))
            .py(px(3.))
            .rounded(px(999.))
            .text_size(px(t.ui - 1.5))
            .line_height(px(16.))
            .font_weight(FontWeight::MEDIUM)
            .border(px(1.))
            .border_color(if live {
                t.c("success").opacity(0.26)
            } else {
                t.c("border-subtle")
            })
            .bg(if live {
                t.c("success-tint")
            } else {
                t.c("bg-sidebar")
            })
            .text_color(if live {
                t.c("success")
            } else {
                t.c("text-tertiary")
            })
            .child(label);
        card = card.child(
            browser_row(
                this,
                browser.name.clone(),
                hint.into(),
                live,
                false,
                row().child(pill),
            )
            .border_t(px(0.5))
            .border_color(t.c("border-subtle")),
        );
    }
    if auto || !data.profiles.is_empty() {
        card = card.child(extension_download(this, cx))
    }
    card
}
