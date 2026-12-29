//! The sidebar, composer and settings share one usage preference snapshot.
use gpui::{AnyElement, Context, Div, FontWeight, Role, Stateful, Window, div, prelude::*, px};
use serde_json::json;

use super::{
    TokenUnit,
    agents_page::agent_tile,
    controls::{
        card, danger_btn, first_group_head, group_head, inline_select_menu, page_header,
        secondary_btn, segmented, select_trigger, setting_row, switch_btn,
    },
};
use crate::{
    Message, Workbench,
    settings_live::LogStatus,
    ui::{Theme, col, icon, row},
    usage_live::{format_bytes_compact, format_local_date, format_relative_ago},
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum TurnUsageDisplay {
    #[default]
    Cost,
    Tokens,
    Both,
}

fn turn_display_row(this: &Workbench, cx: &mut Context<Workbench>) -> Stateful<Div> {
    let t = this.theme;
    setting_row(
        t,
        "usage-turn-display",
        this.settings.row_state(),
        false,
        t.setting("usage:settings.turnDisplay.name"),
        Some(t.setting("usage:settings.turnDisplay.description")),
        segmented(
            t,
            "usage-turn-display-pick",
            this.settings.usage_turn_display,
            &[
                (
                    TurnUsageDisplay::Cost,
                    t.setting("usage:settings.turnDisplay.cost"),
                ),
                (
                    TurnUsageDisplay::Tokens,
                    t.setting("usage:settings.turnDisplay.tokens"),
                ),
                (
                    TurnUsageDisplay::Both,
                    t.setting("usage:settings.turnDisplay.both"),
                ),
            ],
            cx,
            |this, display, _, cx| {
                this.settings.usage_turn_display = display;
                this.sync_live_settings(cx);
                cx.notify();
            },
        ),
    )
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Operation {
    Sync,
    Reimport(String),
    Clear,
}

impl LogStatus {
    fn can_reimport(&self) -> bool {
        self.shared_with.is_none() && self.found == Some(true)
    }

    fn facts(&self, t: Theme, name: impl Fn(&str) -> String, scanning: bool) -> String {
        if self.failed {
            return t.setting("usage:page.syncFailed").to_owned();
        }
        if let Some(agent) = &self.shared_with {
            return t
                .setting("usage:settings.sharedWith")
                .replace("{{agent}}", &name(agent));
        }
        let mut text = match self.found {
            None if scanning => t.setting("usage:page.syncing").to_owned(),
            None => t.setting("usage:settings.notRead").to_owned(),
            Some(false) => t.setting("usage:settings.notFound").to_owned(),
            Some(true) => {
                let count = crate::composer::format_live_tokens(self.rows, t.zh, TokenUnit::Exact);
                if let Some(first) = self.first {
                    let covers = if self.rows == 1 {
                        t.setting("usage:settings.covers_one")
                    } else {
                        t.setting("usage:settings.covers_other")
                    };
                    covers
                        .replace("{{date}}", &format_local_date(first))
                        .replace("{{requests}}", &count)
                } else if self.rows > 0 {
                    format!("{count} {}", t.tr("requests", "次请求"))
                } else {
                    t.setting("usage:settings.coversNone").to_owned()
                }
            }
        };
        if let Some(at) = self.synced_at {
            let now = time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000;
            let ago = format_relative_ago(at, now as i64, t);
            text.push_str(" · ");
            text.push_str(&t.setting("usage:settings.synced").replace("{{ago}}", &ago));
        }
        text
    }
}

impl Workbench {
    fn usage_log_name(&self, id: &str) -> String {
        if let Some(name) = self
            .live
            .as_ref()
            .and_then(|c| c.agents().iter().find(|a| a.id == id))
            .map(|a| &a.name)
        {
            return name.clone();
        }
        match id {
            "claude-code" => "Claude Code",
            "codex" => "Codex",
            "opencode" => "OpenCode",
            "pi" => "Pi",
            "antigravity" => "Google Antigravity",
            _ => id,
        }
        .to_owned()
    }

    fn example_logs(&self) -> Vec<LogStatus> {
        [
            ("claude-code", "ClaudeMark"),
            ("codex", "CodexMark"),
            ("opencode", "OpenCodeMark"),
        ]
        .into_iter()
        .map(|(id, mark)| {
            let count = self
                .sessions
                .iter()
                .filter(|s| s.agent == mark)
                .flat_map(|s| &s.messages)
                .filter(|m| matches!(m, Message::User(_)))
                .count();
            LogStatus {
                agent_id: id.into(),
                found: Some(count != 0),
                failed: false,
                rows: if self.settings.preview_cleared_logs.contains(id) {
                    0
                } else {
                    count as u64
                },
                first: None,
                synced_at: None,
                shared_with: None,
            }
        })
        .collect()
    }

    fn confirm_usage_change(
        &mut self,
        operation: Operation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        let (title, description, label) = match &operation {
            Operation::Reimport(agent) => {
                let name = self.usage_log_name(agent);
                (
                    t.setting("usage:settings.reimport.title")
                        .replace("{{agent}}", &name),
                    t.setting("usage:settings.reimport.description")
                        .replace("{{agent}}", &name),
                    t.setting("usage:settings.reimport.confirm"),
                )
            }
            Operation::Clear => (
                t.setting("usage:settings.clear.title").to_owned(),
                t.setting("usage:settings.clear.description").to_owned(),
                t.setting("usage:settings.clear.confirm"),
            ),
            Operation::Sync => return,
        };
        self.settings.request_confirmation(
            title,
            description,
            label,
            window,
            cx,
            move |this, _, cx| this.maintain_usage(operation, cx),
        );
    }

    fn maintain_usage(&mut self, operation: Operation, cx: &mut Context<Self>) {
        if self.live.is_none() {
            match operation {
                Operation::Sync => self.settings.preview_cleared_logs.clear(),
                Operation::Reimport(id) => {
                    self.settings.preview_cleared_logs.remove(&id);
                }
                Operation::Clear => {
                    self.settings.preview_cleared_logs = self
                        .example_logs()
                        .into_iter()
                        .map(|log| log.agent_id)
                        .collect()
                }
            }
            cx.notify();
            return;
        }
        let t = self.theme;
        if self.live_settings.maintenance.is_some()
            || self
                .live_settings
                .today
                .as_ref()
                .is_some_and(|s| s.scanning)
        {
            self.notice(t.setting("usage:page.syncing"), cx);
            return;
        }
        let data = match operation {
            Operation::Sync => json!({"action":"sync"}),
            Operation::Reimport(agent) => {
                json!({"action":"reimport","agentId":agent,"confirm":true})
            }
            Operation::Clear => json!({"action":"clearRecord","confirm":true}),
        };
        self.live_settings.maintenance = self.send_service("settings", self.active, data, cx);
        if self.live_settings.maintenance.is_none() {
            self.notice(t.tr("Usage operation failed.", "用量操作失败。"), cx);
        }
        cx.notify();
    }
}

fn disabled(t: Theme, caption: &'static str, danger: bool) -> AnyElement {
    row()
        .h(px(30.))
        .px(px(11.))
        .rounded(px(7.))
        .opacity(0.5)
        .text_size(px(t.ui - 0.5))
        .text_color(if danger {
            t.c("danger")
        } else {
            t.c("shell-muted")
        })
        .when(danger, |s| s.bg(t.c("danger-tint")))
        .when(!danger, |s| {
            s.border_1().border_color(t.c("border-default"))
        })
        .child(caption)
        .into_any_element()
}

fn logs(this: &Workbench, logs: &[LogStatus], busy: bool, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let status = this.live_settings.today.as_ref();
    let sync = if busy {
        disabled(t, t.setting("usage:page.syncing"), false)
    } else {
        secondary_btn(
            t,
            "sync-live-logs",
            t.setting("usage:page.sync"),
            Some("RefreshIcon"),
            cx,
            |this, _, cx| this.maintain_usage(Operation::Sync, cx),
        )
        .into_any_element()
    };
    let head = row()
        .gap(px(8.))
        .when_some(status.and_then(|s| s.progress.as_ref()), |el, p| {
            el.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(
                        t.setting("usage:page.importing")
                            .replace("{{done}}", &format_bytes_compact(p.done))
                            .replace("{{total}}", &format_bytes_compact(p.bytes)),
                    ),
            )
        })
        .child(sync);
    let mut content = col();
    for (i, log) in logs.iter().enumerate() {
        let id = log.agent_id.clone();
        let title = this.usage_log_name(&id);
        let facts = log.facts(t, |a| this.usage_log_name(a), busy);
        let label = t.setting("usage:settings.reimport.button");
        let action = if busy || !log.can_reimport() {
            disabled(t, label, false)
        } else {
            secondary_btn(
                t,
                ("usage-reimport", i),
                label,
                None,
                cx,
                move |this, window, cx| {
                    this.confirm_usage_change(Operation::Reimport(id.clone()), window, cx);
                },
            )
            .into_any_element()
        };
        let label = row()
            .flex_1()
            .min_w_0()
            .gap(px(10.))
            .child(agent_tile(&log.agent_id, 24., None, false, t))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_color(t.c("shell-strong"))
                            .font_weight(FontWeight::MEDIUM)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .line_height(px(16.))
                            .text_color(t.c(if log.failed { "danger" } else { "shell-muted" }))
                            .child(facts),
                    ),
            );
        let line = if this.settings.narrow_page {
            col()
        } else {
            row()
        };
        content = content.child(
            line.px(px(16.))
                .py(px(10.))
                .min_h(px(60.))
                .gap(px(8.))
                .when(i > 0, |s| {
                    s.border_t(px(0.5)).border_color(t.c("border-subtle"))
                })
                .child(label)
                .child(action),
        );
    }
    col()
        .child(group_head(
            t,
            t.setting("usage:settings.groups.logs"),
            Some(logs.len()),
            Some(head.into_any_element()),
            None,
        ))
        .child(card(t, false).child(this.settings.row_state().apply(
            col().id("usage-logs").child(content),
            "usage-logs",
            t,
            true,
            t.setting("usage:settings.groups.logs"),
        )))
}

#[allow(dead_code)]
fn indicators(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let mut options = row().flex_wrap().gap(px(6.));
    // Preserve the old reset preference on disk. The tray now decides when
    // to display the reset time from the plan's exhausted state.
    for (i, label) in [
        t.setting("usage:settings.indicators.context"),
        t.setting("usage:settings.indicators.quota"),
    ]
    .into_iter()
    .enumerate()
    {
        let on = this.settings.usage_composer_pills[i];
        options = options.child(
            row()
                .id(("usage-indicator", i))
                .role(Role::Button)
                .aria_label(label)
                .aria_toggled(on.into())
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
                .cursor_pointer()
                .rounded_full()
                .px(px(10.))
                .h(px(28.))
                .gap(px(5.))
                .text_size(px(t.ui - 1.))
                .border(px(0.5))
                .border_color(t.c(if on { "control-on" } else { "border-default" }))
                .bg(t.c(if on { "control-on-tint" } else { "shell-card" }))
                .text_color(t.c(if on { "control-on" } else { "shell-ink" }))
                .hover(|s| s.border_color(t.c("control-on")))
                .on_click(cx.listener(move |app, _, _, cx| {
                    app.settings.usage_composer_pills[i] = !on;
                    app.sync_live_settings(cx);
                    cx.notify();
                }))
                .when(on, |s| s.child(icon("Tick02Icon", 13., t.c("control-on"))))
                .child(label),
        );
    }
    options
}

pub(crate) fn render_storage_usage_section(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let s = &this.settings;
    let state = s.row_state();
    let status = this.live_settings.today.as_ref();
    let busy = this.live_settings.maintenance.is_some() || status.is_some_and(|v| v.scanning);
    let sample;
    let sources = if this.live.is_some() {
        status.map_or(&[][..], |v| &v.logs)
    } else {
        sample = this.example_logs();
        sample.as_slice()
    };
    let sidebar = [
        (0, t.setting("usage:settings.sidebar.today"), None),
        (1, t.setting("usage:settings.sidebar.cost"), None),
        (2, t.setting("usage:settings.sidebar.limit"), None),
        (3, t.setting("usage:settings.sidebar.off"), None),
    ];
    let mut usage_card = card(t, false).child(setting_row(
        t,
        "usage-scan",
        state,
        true,
        t.setting("usage:settings.fromComputer.name"),
        Some(t.setting("usage:settings.fromComputer.description")),
        switch_btn(
            t,
            "sw-usage-scan",
            s.usage_local_scan,
            false,
            cx,
            |this, _, cx| {
                this.settings.usage_local_scan = !this.settings.usage_local_scan;
                this.sync_live_settings(cx);
                cx.notify();
            },
        ),
    ));
    if this.live_settings.today_failed {
        usage_card = usage_card.child(setting_row(
            t,
            "usage-read-error",
            state,
            false,
            t.tr("Could not read usage", "读取用量失败"),
            None,
            secondary_btn(
                t,
                "retry-live-logs",
                t.tr("Retry", "重试"),
                Some("RefreshIcon"),
                cx,
                |this, _, cx| this.refresh_today(cx),
            ),
        ));
    }
    usage_card = usage_card
        .child(setting_row(
            t,
            "usage-units",
            state,
            false,
            t.setting("usage:settings.tokenUnit.name"),
            Some(t.setting("usage:settings.tokenUnit.description")),
            segmented(
                t,
                "usage-units-pick",
                s.usage_token_unit,
                &[
                    (
                        TokenUnit::Compact,
                        t.setting("usage:settings.tokenUnit.locale"),
                    ),
                    (TokenUnit::Kmb, t.setting("usage:settings.tokenUnit.kmb")),
                ],
                cx,
                |this, unit, _, cx| {
                    this.settings.usage_token_unit = unit;
                    this.sync_live_settings(cx);
                    cx.notify();
                },
            ),
        ))
        .child(turn_display_row(this, cx))
        .child(setting_row(
            t,
            "usage-sidebar",
            state,
            false,
            t.setting("usage:settings.sidebar.name"),
            Some(t.setting("usage:settings.sidebar.description")),
            select_trigger(
                t,
                "menu-usage-sidebar",
                s.open_menu,
                None,
                sidebar[s.usage_sidebar_mode].1,
                cx,
            ),
        ))
        .when(s.open_menu == Some("menu-usage-sidebar"), |el| {
            el.child(inline_select_menu(
                t,
                "menu-usage-sidebar-opt",
                s.usage_sidebar_mode,
                &sidebar,
                cx,
                |this, value, _, cx| {
                    this.settings.usage_sidebar_mode = value;
                    this.sync_live_settings(cx);
                    cx.notify();
                },
            ))
        });

    col()
        .child(group_head(
            t,
            t.setting("storage.groups.usage"),
            None,
            None,
            None,
        ))
        .child(usage_card)
        .when(s.usage_local_scan && !sources.is_empty(), |el| {
            el.child(logs(this, sources, busy, cx))
        })
}

pub(crate) fn render_clear_record_row(
    this: &Workbench,
    first: bool,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let t = this.theme;
    let state = this.settings.row_state();
    let status = this.live_settings.today.as_ref();
    let busy = this.live_settings.maintenance.is_some() || status.is_some_and(|v| v.scanning);
    let recorded = if this.live.is_some() {
        status.is_some_and(|v| v.recorded)
    } else {
        this.example_logs().iter().any(|v| v.rows > 0)
    };
    let caption = t.setting("usage:settings.clear.button");
    let clear = if !recorded || busy {
        disabled(t, caption, true)
    } else {
        danger_btn(t, "usage-clear", caption, false, cx, |this, window, cx| {
            this.confirm_usage_change(Operation::Clear, window, cx);
        })
        .into_any_element()
    };
    setting_row(
        t,
        "usage-record",
        state,
        first,
        t.setting("usage:settings.clear.name"),
        Some(t.setting("usage:settings.clear.description")),
        clear,
    )
}

#[allow(dead_code)]
pub(super) fn render(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let s = &this.settings;
    let state = s.row_state();
    let status = this.live_settings.today.as_ref();
    let busy = this.live_settings.maintenance.is_some() || status.is_some_and(|v| v.scanning);
    let sample;
    let sources = if this.live.is_some() {
        status.map_or(&[][..], |v| &v.logs)
    } else {
        sample = this.example_logs();
        sample.as_slice()
    };
    let recorded = if this.live.is_some() {
        status.is_some_and(|v| v.recorded)
    } else {
        sources.iter().any(|v| v.rows > 0)
    };
    let mut source = card(t, false).child(setting_row(
        t,
        "usage-scan",
        state,
        true,
        t.setting("usage:settings.fromComputer.name"),
        Some(t.setting("usage:settings.fromComputer.description")),
        switch_btn(
            t,
            "sw-usage-scan",
            s.usage_local_scan,
            false,
            cx,
            |this, _, cx| {
                this.settings.usage_local_scan = !this.settings.usage_local_scan;
                this.sync_live_settings(cx);
                cx.notify();
            },
        ),
    ));
    if this.live_settings.today_failed {
        source = source.child(setting_row(
            t,
            "usage-read-error",
            state,
            false,
            t.tr("Could not read usage", "读取用量失败"),
            None,
            secondary_btn(
                t,
                "retry-live-logs",
                t.tr("Retry", "重试"),
                Some("RefreshIcon"),
                cx,
                |this, _, cx| this.refresh_today(cx),
            ),
        ));
    }
    let sidebar = [
        (0, t.setting("usage:settings.sidebar.today"), None),
        (1, t.setting("usage:settings.sidebar.cost"), None),
        (2, t.setting("usage:settings.sidebar.limit"), None),
        (3, t.setting("usage:settings.sidebar.off"), None),
    ];
    let display = card(t, false)
        .child(setting_row(
            t,
            "usage-sidebar",
            state,
            true,
            t.setting("usage:settings.sidebar.name"),
            Some(t.setting("usage:settings.sidebar.description")),
            select_trigger(
                t,
                "menu-usage-sidebar",
                s.open_menu,
                None,
                sidebar[s.usage_sidebar_mode].1,
                cx,
            ),
        ))
        .when(s.open_menu == Some("menu-usage-sidebar"), |el| {
            el.child(inline_select_menu(
                t,
                "menu-usage-sidebar-opt",
                s.usage_sidebar_mode,
                &sidebar,
                cx,
                |this, value, _, cx| {
                    this.settings.usage_sidebar_mode = value;
                    this.sync_live_settings(cx);
                    cx.notify();
                },
            ))
        })
        .child(setting_row(
            t,
            "usage-indicators",
            state,
            false,
            t.setting("usage:settings.indicators.name"),
            Some(t.setting("usage:settings.indicators.description")),
            indicators(this, cx),
        ))
        .child(setting_row(
            t,
            "usage-units",
            state,
            false,
            t.setting("usage:settings.tokenUnit.name"),
            Some(t.setting("usage:settings.tokenUnit.description")),
            segmented(
                t,
                "usage-units-pick",
                s.usage_token_unit,
                &[
                    (
                        TokenUnit::Compact,
                        t.setting("usage:settings.tokenUnit.locale"),
                    ),
                    (TokenUnit::Kmb, t.setting("usage:settings.tokenUnit.kmb")),
                ],
                cx,
                |this, unit, _, cx| {
                    this.settings.usage_token_unit = unit;
                    this.sync_live_settings(cx);
                    cx.notify();
                },
            ),
        ))
        .child(turn_display_row(this, cx));
    let caption = t.setting("usage:settings.clear.button");
    let clear = if !recorded || busy {
        disabled(t, caption, true)
    } else {
        danger_btn(t, "usage-clear", caption, false, cx, |this, window, cx| {
            this.confirm_usage_change(Operation::Clear, window, cx);
        })
        .into_any_element()
    };
    col()
        .child(page_header(
            t,
            t.setting("usage:settings.title"),
            t.setting("usage:settings.description"),
        ))
        .child(first_group_head(
            t,
            t.setting("usage:settings.groups.sources"),
            None,
            None,
            None,
        ))
        .child(source)
        .when(s.usage_local_scan && !sources.is_empty(), |s| {
            s.child(logs(this, sources, busy, cx))
        })
        .child(group_head(
            t,
            t.setting("usage:settings.groups.display"),
            None,
            None,
            None,
        ))
        .child(display)
        .child(group_head(
            t,
            t.setting("usage:settings.groups.danger"),
            None,
            None,
            None,
        ))
        .child(card(t, false).child(setting_row(
            t,
            "usage-record",
            state,
            true,
            t.setting("usage:settings.clear.name"),
            Some(t.setting("usage:settings.clear.description")),
            clear,
        )))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_owner_of_a_detected_log_can_reimport_it() {
        let mut log = LogStatus {
            agent_id: "codex".into(),
            rows: 0,
            failed: false,
            found: None,
            first: None,
            synced_at: None,
            shared_with: None,
        };
        assert!(!log.can_reimport());
        log.found = Some(false);
        assert!(!log.can_reimport());
        log.found = Some(true);
        assert!(log.can_reimport());
        log.shared_with = Some("codex-alt".into());
        assert!(!log.can_reimport());
    }
}
