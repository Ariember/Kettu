use super::controls::{
    card, inline_select_menu, segmented_small, select_trigger, setting_row, switch_btn,
};
use crate::{
    Workbench,
    ui::{Theme, col, icon, row},
};
use gpui::{Context, Div, FontWeight, div, prelude::*, px};
use serde::{Deserialize, Serialize};

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Automatic {
    #[default]
    Download,
    Restart,
    Notify,
    Off,
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Channel {
    #[default]
    Stable,
    Beta,
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Source {
    #[default]
    Auto,
    Github,
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct Release {
    pub(crate) channel: Channel,
    pub(crate) automatic: Automatic,
    pub(crate) source: Source,
}

fn callout(t: Theme) -> Div {
    let lead = t.setting("about.channel.calloutLead");
    let detail = t
        .setting("about.channel.calloutBody")
        .replace("{{minutes}}", "10")
        .replace("{{points}}", "+2 ~ +3");
    let style = gpui::HighlightStyle {
        color: Some(t.c("shell-ink")),
        font_weight: Some(FontWeight::MEDIUM),
        ..Default::default()
    };
    row()
        .items_start()
        .gap(px(8.))
        .mt(px(20.))
        .px(px(10.))
        .py(px(8.))
        .rounded(px(5.))
        .border_1()
        .border_color(t.c("border-subtle"))
        .bg(t.c("bg-subtle"))
        .child(
            div()
                .mt(px(2.))
                .child(icon("Clock01Icon", 15., t.c("code-inline"))),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(t.ui - 2.))
                .line_height(px(16.5))
                .text_color(t.c("shell-muted"))
                .child(
                    gpui::StyledText::new(format!("{lead} {detail}"))
                        .with_highlights([(0..lead.len(), style)]),
                ),
        )
}

fn channel(this: &Workbench, cx: &mut Context<Workbench>) -> gpui::Stateful<Div> {
    let t = this.theme;
    let state = this.settings.row_state();
    let cloud = this.settings.use_kettu_cloud;
    let id = "updates-channel";
    let title = t.setting("about.channel.name");
    let line = if state.narrow {
        col().gap(px(10.))
    } else {
        row().justify_between().gap(px(24.))
    };
    let label = col()
        .flex_1()
        .min_w_0()
        .gap(px(2.))
        .child(
            row()
                .flex_wrap()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(t.ui))
                        .line_height(px(18.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(title),
                )
                .when(cloud, |el| {
                    el.child(
                        div()
                            .rounded_full()
                            .px(px(7.))
                            .py(px(2.))
                            .text_size(px(t.ui - 2.))
                            .line_height(px(16.))
                            .text_color(t.c("code-inline"))
                            .bg(t.c("bg-code-inline"))
                            .child(t.setting("about.channel.pointsTag")),
                    )
                }),
        )
        .child(
            div()
                .text_size(px(t.ui - 1.))
                .line_height(px(16.))
                .text_color(t.c("shell-muted"))
                .child(t.setting("about.channel.description")),
        );
    let selector = segmented_small(
        t,
        "updates-channel-mode",
        this.settings.release.channel,
        &[
            (Channel::Stable, t.setting("about.channel.stable")),
            (Channel::Beta, t.setting("about.channel.beta")),
        ],
        cx,
        |this, selected, _, cx| {
            this.settings.release.channel = selected;
            this.sync_live_settings(cx);
            this.sync_desktop_update_preferences(cx);
            cx.notify();
        },
    );
    state
        .apply(
            col().id(id).py(px(12.)).pl(px(16.)).pr(px(12.)),
            id,
            t,
            true,
            title,
        )
        .child(line.child(label).child(selector))
        .when(cloud, |el| el.child(callout(t)))
}

fn release_settings(this: &Workbench, group: Div, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let state = this.settings.row_state();
    let cloud = this.settings.use_kettu_cloud;
    let release = this.settings.release;
    let automatic = [
        (
            Automatic::Download,
            t.setting("about.automatic.download"),
            None,
        ),
        (
            Automatic::Restart,
            t.setting("about.automatic.restart"),
            None,
        ),
        (Automatic::Notify, t.setting("about.automatic.notify"), None),
        (Automatic::Off, t.setting("about.automatic.off"), None),
    ];
    let options = [
        (Source::Auto, t.setting("about.source.auto"), None),
        (Source::Github, t.setting("about.source.github"), None),
    ];
    let live = this.live.is_some();
    let has_mirrors = this
        .live_settings
        .system
        .desktop_update
        .snapshot
        .as_ref()
        .is_some_and(|s| s.has_mirrors);
    let source = if cloud {
        release.source
    } else {
        Source::Github
    };
    let detail = if !cloud {
        t.setting("about.source.local")
    } else if live {
        if source == Source::Github {
            t.tr(
                "Download native Ariember/Oinas releases directly from GitHub Releases and verify with sha256sums.txt.",
                "直接从 GitHub Releases 下载 Ariember/Oinas 原生发行版，并通过 sha256sums.txt 校验。",
            )
        } else if has_mirrors {
            t.tr(
                "Prefer configured Ariember/Oinas native mirrors and fall back to GitHub Releases automatically. Every installer is verified with sha256sums.txt.",
                "优先使用已配置的 Ariember/Oinas 原生镜像源，失败时自动回退到 GitHub Releases；所有安装包均做 sha256sums.txt 校验。",
            )
        } else {
            t.tr(
                "Automatically select Ariember/Oinas native release sources (currently GitHub Releases with sha256sums.txt verification; never installs upstream Electron builds).",
                "自动选择 Ariember/Oinas 原生更新源（当前使用 GitHub Releases 并做 sha256sums.txt 校验，不会安装上游 Electron 版本）。",
            )
        }
    } else if source == Source::Github {
        t.setting("about.source.githubDetail")
    } else {
        t.setting("about.source.autoDetail")
    };
    let menu = this.settings.open_menu;
    let auto_id = "updates-automatic-select";
    let source_id = "updates-source-select";
    let button = if cloud {
        select_trigger(t, source_id, menu, None, options[source as usize].1, cx)
            .w(px(240.))
            .into_any_element()
    } else {
        div()
            .text_size(px(t.ui))
            .text_color(t.c("shell-muted"))
            .child(if live {
                "GitHub · Ariember/Oinas"
            } else {
                options[source as usize].1
            })
            .into_any_element()
    };
    group
        .child(channel(this, cx))
        .child(setting_row(
            t,
            "updates-automatic",
            state,
            false,
            t.setting("about.automatic.name"),
            Some(t.setting("about.automatic.description")),
            select_trigger(
                t,
                auto_id,
                menu,
                None,
                automatic[release.automatic as usize].1,
                cx,
            )
            .w(px(240.)),
        ))
        .when(menu == Some(auto_id), |el| {
            el.child(inline_select_menu(
                t,
                auto_id,
                release.automatic,
                &automatic,
                cx,
                |this, choice, _, cx| {
                    this.settings.release.automatic = choice;
                    this.sync_live_settings(cx);
                    this.sync_desktop_update_preferences(cx);
                    cx.notify();
                },
            ))
        })
        .child(setting_row(
            t,
            "updates-source",
            state,
            false,
            t.setting("about.source.name"),
            Some(detail),
            button,
        ))
        .when(cloud && menu == Some(source_id), |el| {
            el.child(inline_select_menu(
                t,
                source_id,
                source,
                &options,
                cx,
                |this, choice, _, cx| {
                    this.settings.release.source = choice;
                    this.sync_live_settings(cx);
                    this.sync_desktop_update_preferences(cx);
                    cx.notify();
                },
            ))
        })
}

pub(super) fn render(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let show_release = !this.is_remote_workspace();
    let group = card(t, false);
    let group = if show_release {
        release_settings(this, group, cx)
    } else {
        group
    };
    let group = group.when(show_release, |group| {
        group.child(setting_row(
            t,
            "updates-check-agents",
            this.settings.row_state(),
            false,
            t.setting("harnesses.checkUpdates.name"),
            Some(t.setting("harnesses.checkUpdates.description")),
            switch_btn(
                t,
                "sw-updates-check-agents",
                this.settings.check_agents,
                false,
                cx,
                |this, _, cx| {
                    this.settings.check_agents = !this.settings.check_agents;
                    if this.live_settings.active_agent_action() != Some("checkUpdates") {
                        this.live_settings.agents_extra.last_updates_note = None;
                    }
                    this.sync_live_settings(cx);
                    cx.notify();
                },
            ),
        ))
    });
    group.child(setting_row(
        t,
        "updates-extensions",
        this.settings.row_state(),
        !show_release,
        t.setting("about.autoUpdateSafeExtensions.name"),
        Some(t.setting("about.autoUpdateSafeExtensions.description")),
        switch_btn(
            t,
            "sw-updates-extensions",
            this.settings.auto_update_extensions,
            this.is_remote_workspace(),
            cx,
            |this, _, cx| {
                this.settings.auto_update_extensions = !this.settings.auto_update_extensions;
                this.sync_live_settings(cx);
                cx.notify();
            },
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_value, json, to_value};
    #[test]
    fn existing_profiles_keep_release_defaults_and_invalid_choices_are_rejected() {
        let release: Release = from_value(json!({})).unwrap();
        assert_eq!(
            to_value(release).unwrap(),
            json!({"automatic":"download","channel":"stable","source":"auto"})
        );
        for value in [
            json!({"source":"untrusted"}),
            json!({"automatic":"silent"}),
            json!({"channel":"nightly"}),
        ] {
            assert!(from_value::<Release>(value).is_err());
        }
        let custom = json!({"source":"github","channel":"beta","automatic":"restart"});
        assert_eq!(
            to_value(from_value::<Release>(custom.clone()).unwrap()).unwrap(),
            custom
        );
    }
}
