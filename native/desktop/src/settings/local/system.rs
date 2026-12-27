mod advanced;
pub(crate) use advanced::proxy_field;
mod reports;

use gpui::{ClipboardItem, Context, Div, SharedString, Stateful, div, prelude::*, px};
use std::collections::BTreeSet;

use crate::{
    Workbench,
    settings::{
        SectionId,
        agents_page::render_agent_task_confirm_card,
        controls::{
            card, first_group_head, ghost_btn, group_head, page_header, primary_btn, row_label,
            secondary_btn, setting_row,
        },
    },
    settings_live::LiveSettingsAgent,
    ui::{Theme, col, row},
};

use super::controls::{
    BUG_ISSUE_URL, CONTACT_EMAIL, FEATURE_ISSUE_URL, KETTU_APP_VERSION, SOURCE_URL, ServiceStatus,
    X_URL, app_hero_card, community_url, copy_diagnostics_btn, count_available_updates,
    open_public_url, retry_service_btn,
};
pub(in crate::settings) use advanced::advanced;

fn pending_harnesses(this: &Workbench) -> Vec<&LiveSettingsAgent> {
    let mut seen = BTreeSet::new();
    this.live_settings
        .agents_overview
        .iter()
        .flat_map(|s| &s.agents)
        .filter(|agent| {
            agent.update_available && !agent.update_skipped && seen.insert(&agent.harness_id)
        })
        .collect()
}

fn build_status(t: Theme) -> &'static str {
    // Packaged GPUI builds are distributed as standalone binaries; they cannot
    // safely run the Electron application's installer on top of this program.
    if cfg!(debug_assertions) {
        t.setting("about.updates.offDevelopment")
    } else {
        t.setting("about.updates.none")
    }
}

fn whats_new(t: Theme, id: &'static str, cx: &mut Context<Workbench>) -> Stateful<Div> {
    secondary_btn(
        t,
        id,
        t.setting("about.updates.whatsNew"),
        None,
        cx,
        |this, window, cx| this.open_installed_notes(window, cx),
    )
}

pub(in crate::settings) fn updates(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    this.ensure_desktop_update(cx);
    this.ensure_fleet_updates(cx);
    this.ensure_extension_status(cx);
    this.ensure_browser_connection(cx);
    let t = this.theme;
    let state = this.settings.row_state();
    let busy = this.live_settings.system.desktop_update.checking()
        || this.live_settings.active_agent_action() == Some("checkUpdates")
        || this.live_settings.system.extensions.checking()
        || this.live_settings.system.fleet.checking();
    let live = this.live.is_some() && !this.is_remote_workspace();
    let title = t.setting("sections.updates");
    let header = col()
        .gap(px(4.))
        .child(
            row()
                .gap(px(16.))
                .justify_between()
                .child(page_header(t, title, ""))
                .when(live, |r| {
                    r.child(
                        secondary_btn(
                            t,
                            "updates-check-all",
                            if busy {
                                t.setting("about.updates.checking")
                            } else {
                                t.setting("about.updates.check")
                            },
                            None,
                            cx,
                            |this, _, cx| this.check_installed_updates(cx),
                        )
                        .when(busy, |el| el.opacity(0.6).cursor_default()),
                    )
                }),
        )
        .child(
            div()
                .text_size(px(t.ui))
                .line_height(px(20.))
                .text_color(t.c("shell-text"))
                .child(t.setting("pages.updates")),
        );
    let overview = if live {
        this.render_desktop_update_overview(state, whats_new(t, "updates-whats-new", cx), cx)
    } else {
        setting_row(
            t,
            "updates-overview",
            state,
            true,
            title,
            None,
            div()
                .text_size(px(t.ui - 1.))
                .text_color(t.c("shell-muted"))
                .child(t.setting("about.updates.notChecked")),
        )
    };
    let mut body = col()
        .child(header)
        .child(card(t, true).mt(px(32.)).child(overview));

    body = body.child(this.render_fleet_updates(cx));
    body = body.children(this.browser_update_group(cx));
    let agents = pending_harnesses(this);
    let note = this.live_settings.agents_extra.last_updates_note.as_deref();
    if live && (!agents.is_empty() || busy || note.is_some()) {
        let mut harnesses = card(t, false);
        if agents.is_empty() {
            let message = if busy {
                t.setting("about.updates.checking")
            } else {
                note.unwrap_or_else(|| t.setting("about.updates.notChecked"))
            };
            harnesses = harnesses.child(setting_row(
                t,
                "updates-harnesses",
                state,
                true,
                message,
                None,
                secondary_btn(
                    t,
                    "open-harnesses",
                    t.tr("Open Harnesses", "前往 Harness 设置"),
                    None,
                    cx,
                    |this, _, cx| {
                        this.settings.open_section(SectionId::Harnesses);
                        cx.notify();
                    },
                ),
            ));
        } else {
            for (index, agent) in agents.into_iter().enumerate() {
                let id = agent.id.clone();
                let current = agent.cli_version.as_deref().or(agent.version.as_deref());
                let target = agent
                    .update_version
                    .as_deref()
                    .or(agent.managed_update_version.as_deref());
                let versions = match (current, target) {
                    (Some(before), Some(after)) => Some(format!("{before} → {after}")),
                    (None, target) => target.map(str::to_owned),
                    (current, None) => current.map(str::to_owned),
                };
                let line = if state.narrow {
                    col()
                } else {
                    row().justify_between()
                };
                let mut line = line
                    .gap(px(10.))
                    .py(px(12.))
                    .px(px(16.))
                    .when(index > 0, |el| {
                        el.border_t(px(0.5)).border_color(t.c("border-subtle"))
                    })
                    .child(row_label(t, &agent.harness_name, versions.as_deref()));
                if agent.can_update {
                    line = line.child(secondary_btn(
                        t,
                        ("update-cli", index),
                        t.setting("about.updates.update"),
                        None,
                        cx,
                        move |this, _, cx| this.open_live_agent_update_confirm(&id, cx),
                    ));
                } else {
                    line = line.child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Installed manually · no automatic update command",
                                "手动安装 · 没有自动更新命令",
                            )),
                    );
                }
                harnesses = harnesses.child(line);
            }
        }
        body = body
            .child(group_head(
                t,
                t.tr("Agent harnesses", "智能体 Harness"),
                None,
                None,
                None,
            ))
            .child(harnesses);
    }
    if this.live_settings.agents_extra.task_confirm.is_some() {
        body = body.child(render_agent_task_confirm_card(this, cx));
    }

    body.child(group_head(
        t,
        t.tr("Marketplace extensions", "市场扩展"),
        None,
        None,
        None,
    ))
    .child(this.render_extension_summary(true, cx))
    .child(group_head(
        t,
        t.setting("about.groups.preferences"),
        None,
        None,
        None,
    ))
    .child(crate::settings::update_preferences::render(this, cx))
}

fn browser_offer(this: &Workbench) -> Option<&str> {
    let connection = &this.live_settings.browser_connection;
    if this.live.is_none() || this.is_remote_workspace() || connection.failed {
        return None;
    }
    connection.snapshot.updates.as_ref()?.offer()
}

fn update_counts(this: &Workbench) -> (usize, usize) {
    if this.live.is_none() || this.is_remote_workspace() {
        return (0, 0);
    }
    let (available, review) = this
        .live_settings
        .system
        .fleet
        .counts(this.live_hosts.snapshot.as_ref());
    let mut ready = 0;
    let mut manual = 0;
    for agent in pending_harnesses(this) {
        if agent.task_kind.as_deref() == Some("update")
            && matches!(agent.task_state.as_deref(), Some("failed" | "running"))
        {
            continue;
        }
        if agent.can_update {
            ready += 1;
        } else {
            manual += 1;
        }
    }
    let failed = count_available_updates(
        this.live_settings
            .agents_overview
            .iter()
            .flat_map(|s| &s.agents)
            .map(|a| {
                a.is_default
                    && a.task_kind.as_deref() == Some("update")
                    && a.task_state.as_deref() == Some("failed")
                    && !a.update_skipped
            }),
    );
    let desktop_available = usize::from(this.live_settings.system.desktop_update.available());
    let desktop_attention = usize::from(this.live_settings.system.desktop_update.attention());
    (
        available + ready + desktop_available + usize::from(browser_offer(this).is_some()),
        review + manual + failed + desktop_attention,
    )
}

// Reading the same snapshots as Updates avoids starting checks while navigating or typing.
pub(in crate::settings) fn navigation_mark(
    this: &Workbench,
    section: SectionId,
) -> Option<(String, Div)> {
    let t = this.theme;
    match section {
        SectionId::Browser => {
            let version = browser_offer(this)?;
            let hint = t
                .setting("browser.engine.extensionUpdateNavHint")
                .replace("{{version}}", version);
            let dot = div()
                .flex_none()
                .size(px(7.))
                .mr(px(4.))
                .rounded_full()
                .bg(t.c("control-on"));
            Some((hint, dot))
        }
        SectionId::Updates => {
            let (available, review) = update_counts(this);
            let (count, bg, fg) = if review > 0 {
                (review, t.c("attention-dot").opacity(0.16), t.c("attention"))
            } else if available > 0 {
                (available, t.c("shell-accent-soft"), t.c("shell-accent"))
            } else {
                return None;
            };
            let badge = row()
                .flex_none()
                .justify_center()
                .min_w(px(18.))
                .h(px(18. * t.ui_scale()))
                .px(px(5.))
                .mr(px(2.))
                .rounded_full()
                .bg(bg)
                .text_color(fg)
                .text_size(px(11. * t.ui_scale()))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(count.to_string());
            Some((about_summary(this, available, review), badge))
        }
        _ => None,
    }
}

fn about_summary(this: &Workbench, available: usize, review: usize) -> String {
    let t = this.theme;
    let (n, key) = if review != 0 {
        (
            review,
            if review == 1 && !t.zh {
                "about.updates.summaryAttention_one"
            } else {
                "about.updates.summaryAttention_other"
            },
        )
    } else {
        (
            available,
            if available == 1 && !t.zh {
                "about.updates.summaryAvailable_one"
            } else {
                "about.updates.summaryAvailable_other"
            },
        )
    };
    if n > 0 {
        t.setting(key).replace("{{count}}", &n.to_string())
    } else if this.live_settings.system.desktop_update.checking()
        || this.live_settings.active_agent_action() == Some("checkUpdates")
        || this.live_settings.system.fleet.checking()
    {
        t.setting("about.updates.checking").to_owned()
    } else if let Some(label) = this.desktop_update_about_label() {
        label
    } else if this.live.is_none() {
        t.setting("about.updates.notChecked").to_owned()
    } else {
        build_status(t).to_owned()
    }
}

impl Workbench {
    pub(crate) fn open_star_repository(&mut self, cx: &mut Context<Self>) {
        open_public_url(self, SOURCE_URL, cx);
    }
}

pub(in crate::settings) fn about(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    this.ensure_system_name(cx);
    this.ensure_desktop_update(cx);
    this.ensure_fleet_updates(cx);
    let (available, review) = update_counts(this);
    let highlight = available + review > 0;
    let star = this.star_button(cx);
    let t = this.theme;
    let state = this.settings.row_state();
    let status = ServiceStatus::current(this);
    let system = this.live_settings.system.system.clone().unwrap_or_else(|| {
        let os = match std::env::consts::OS {
            "windows" => "Windows",
            "macos" => "macOS",
            "linux" => "Linux",
            os => os,
        };
        let arch = match std::env::consts::ARCH {
            "x86_64" => "x64",
            "aarch64" => "arm64",
            arch => arch,
        };
        format!("{os} ({arch})")
    });
    let version = t
        .setting("about.version.line")
        .replace("{{version}}", KETTU_APP_VERSION)
        .replace("{{system}}", &system);
    let mut body = col()
        .child(page_header(
            t,
            t.setting("sections.about"),
            t.setting("pages.about"),
        ))
        .child(app_hero_card(
            this,
            version,
            vec![
                secondary_btn(
                    t,
                    "btn-live-about-github",
                    t.setting("about.github.name"),
                    Some("GithubIcon"),
                    cx,
                    |this, _, cx| open_public_url(this, SOURCE_URL, cx),
                )
                .into_any_element(),
                star.into_any_element(),
            ],
        ));
    // A failed local connection has no settings pages to retry from except About.
    if this.live.is_some() && status.can_retry() {
        let actions = row()
            .gap(px(6.))
            .child(retry_service_btn(t, "btn-live-about-retry", cx))
            .child(copy_diagnostics_btn(
                t,
                "btn-live-about-copy-diag",
                t.tr("Copy diagnostics", "复制诊断摘要"),
                "Copied version, platform, language, theme and service status.",
                "已复制版本、平台、语言、主题和服务状态。",
                cx,
            ));
        body = body.child(card(t, false).mt(px(12.)).child(setting_row(
            t,
            "about-diagnostics",
            state,
            true,
            t.tr("Local service", "本机服务"),
            Some(status.label(t)),
            actions,
        )));
    }
    let show_notes = this.live.is_some() && !this.is_remote_workspace();
    let open_updates = |this: &mut Workbench, _: &mut gpui::Window, cx: &mut Context<Workbench>| {
        this.settings.open_section(SectionId::Updates);
        cx.notify();
    };
    let label = t.setting("about.updates.viewUpdates");
    let view = if highlight {
        primary_btn(t, "about-view-updates", label, None, cx, open_updates)
    } else {
        secondary_btn(t, "about-view-updates", label, None, cx, open_updates)
    };
    let updates = crate::ui::test_target(row(), "about-whats-new")
        .flex_wrap()
        .gap(px(8.))
        .when(show_notes, |el| {
            el.child(whats_new(t, "about-whats-new", cx))
        })
        .child(view.child(crate::ui::icon(
            "ArrowRight01Icon",
            13.,
            t.c(if highlight {
                "primary-foreground"
            } else {
                "shell-ink"
            }),
        )));
    let summary = t
        .setting("about.updates.summaryVersion")
        .replace("{{version}}", KETTU_APP_VERSION);
    let mut update_state = state;
    update_state.narrow = state.narrow
        && this.settings.body_width < (if show_notes { 408. } else { 316. }) * (t.ui / 13.).max(1.);
    let title = about_summary(this, available, review);
    let details = this.live.is_some().then_some(summary.as_str());
    let summary_row = if review > 0 {
        let name = row()
            .gap(px(7.))
            .min_w_0()
            .flex_1()
            .child(
                div()
                    .size(px(7.))
                    .rounded_full()
                    .bg(t.c("warning"))
                    .flex_shrink_0(),
            )
            .child(row_label(t, &title, details));
        let line = if update_state.narrow {
            col()
                .py(px(12.))
                .px(px(14.))
                .gap(px(10.))
                .child(name.w_full())
                .child(updates)
        } else {
            row()
                .min_h(px(60.))
                .py(px(10.))
                .pl(px(16.))
                .pr(px(12.))
                .gap(px(24.))
                .justify_between()
                .child(name)
                .child(updates.flex_shrink_0())
        };
        update_state.apply(
            line.id("about-updates-summary"),
            "about-updates-summary",
            t,
            true,
            &title,
        )
    } else {
        setting_row(
            t,
            "about-updates-summary",
            update_state,
            true,
            &title,
            details,
            updates,
        )
    };
    body = body
        .child(first_group_head(
            t,
            t.setting("about.groups.updates"),
            None,
            None,
            None,
        ))
        .child(card(t, false).child(summary_row))
        .child(group_head(
            t,
            t.setting("about.groups.contact"),
            None,
            None,
            None,
        ));
    let mut issue_state = state;
    issue_state.narrow |= this.settings.body_width < 544. * t.ui_scale();
    let mut issue_buttons = row().flex_wrap().gap(px(8.)).max_w_full();
    for (id, label, url) in [
        (
            "btn-about-bug",
            t.setting("about.issues.reportBug"),
            BUG_ISSUE_URL,
        ),
        (
            "btn-about-feature",
            t.setting("about.issues.suggestFeature"),
            FEATURE_ISSUE_URL,
        ),
    ] {
        let button = secondary_btn(t, id, label, Some("GithubIcon"), cx, move |this, _, cx| {
            open_public_url(this, url, cx)
        });
        #[cfg(feature = "visual-tests")]
        let button = crate::ui::test_target(div(), id).child(button);
        issue_buttons = issue_buttons.child(button);
    }
    let mut contact = card(t, false).child(setting_row(
        t,
        "about-issues",
        issue_state,
        true,
        t.setting("about.issues.name"),
        Some(t.setting("about.issues.description")),
        issue_buttons,
    ));
    let copy = ghost_btn(t, "btn-about-email", "", cx, |this, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(CONTACT_EMAIL.to_owned()));
        this.notice(
            this.theme.tr("Email address copied.", "已复制邮箱地址。"),
            cx,
        );
    })
    .aria_label(t.setting("about.email.copy"))
    .size(px(28.))
    .justify_center()
    .px_0()
    .child(crate::ui::icon("Copy01Icon", 16., t.c("shell-muted")));
    contact = contact.child(setting_row(
        t,
        "about-email",
        state,
        false,
        t.setting("about.email.name"),
        Some(t.setting("about.email.description")),
        copy,
    ));
    for (id, name, description, label, url, icon) in [
        (
            "about-x",
            t.setting("about.x.name"),
            t.setting("about.x.description"),
            t.setting("about.x.open"),
            X_URL,
            "NewTwitterIcon",
        ),
        (
            "about-wechat",
            t.setting("about.wechat.name"),
            t.setting("about.wechat.description"),
            t.setting("about.wechat.open"),
            community_url(t.zh),
            "WechatIcon",
        ),
    ] {
        let button = secondary_btn(
            t,
            SharedString::from(format!("btn-{id}")),
            label,
            Some(icon),
            cx,
            move |this, _, cx| open_public_url(this, url, cx),
        );
        contact = contact.child(setting_row(
            t,
            id,
            state,
            false,
            name,
            Some(description),
            button,
        ));
    }
    body.child(contact)
}
