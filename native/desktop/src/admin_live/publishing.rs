use crate::{
    Workbench,
    settings::{
        SectionId,
        controls::{
            PillTone, card, danger_btn, ghost_btn, group_head, secondary_btn, setting_block_row,
            setting_row, status_pill, switch_btn,
        },
    },
    settings_live::publishing::Status,
    ui::{Theme, col, icon, row},
};
use gpui::{Context, Div, MouseButton, div, prelude::*, px};
use gpui_component::input::Input;
use serde_json::json;

// These are Cloudflare's fixed account links from shared/sharing.ts. No pasted
// value or artifact URL is accepted as a navigation target.
const CREATE_TOKEN: &str = "https://dash.cloudflare.com/profile/api-tokens?permissionGroupKeys=%5B%7B%22key%22%3A%22workers_scripts%22%2C%22type%22%3A%22edit%22%7D%5D&accountId=%2A&zoneId=all&name=Kettu";
const DASHBOARD: &str = "https://dash.cloudflare.com/";

fn label(t: Theme, text: &str) -> Div {
    div()
        .text_size(px(t.ui - 1.))
        .line_height(px(16.))
        .text_color(t.c("shell-muted"))
        .child(text.to_owned())
}

fn account(this: &Workbench, status: &Status, disabled: bool, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let state = this.settings.row_state();
    let title = if status.signed_in {
        this.live_account_label()
    } else {
        None
    }
    .unwrap_or_else(|| t.setting("sharing.kettu.name").to_owned());
    let description = if status.signed_in {
        t.setting("sharing.kettu.description")
    } else {
        t.setting("sharing.kettu.signedOut")
    };
    let mut details = col().min_w_0().flex_1().gap(px(2.)).child(
        row()
            .gap(px(6.))
            .child(
                div()
                    .truncate()
                    .text_size(px(t.ui))
                    .line_height(px(18.))
                    .text_color(t.c("shell-strong"))
                    .child(title),
            )
            .when(status.signed_in, |r| {
                r.child(status_pill(
                    t,
                    PillTone::Success,
                    t.setting("sharing.kettu.signedIn"),
                ))
            }),
    );
    details = details.child(label(t, description));
    let line = row()
        .id("artifacts-kettu-account")
        .pl(px(16.))
        .pr(px(12.))
        .py(px(10.))
        .min_h(px(60.))
        .gap(px(12.))
        .child(icon("UserIcon", 20., t.c("shell-muted")))
        .child(details)
        .when(!status.signed_in, |r| {
            r.child(
                secondary_btn(
                    t,
                    "artifacts-signin",
                    t.setting("sharing.kettu.signIn"),
                    None,
                    cx,
                    |this, _, cx| {
                        if this.live.is_some() {
                            this.sign_in_for_publishing(cx);
                        } else {
                            this.settings.open_section(SectionId::Account);
                            cx.notify();
                        }
                    },
                )
                .text_color(t.c("control-on"))
                .bg(t.c("control-on-tint")),
            )
        });
    let mut desc = t.setting("sharing.auto.description").to_owned();
    for (key, count) in [
        ("blockedFull", status.blocked_full),
        ("blockedLarge", status.blocked_large),
    ] {
        if count > 0 {
            let suffix = if count == 1 && !t.zh { "one" } else { "other" };
            desc.push(' ');
            desc.push_str(
                &t.setting(&format!("sharing.auto.{key}_{suffix}"))
                    .replace("{{count}}", &count.to_string()),
            );
        }
    }
    let mut list = card(t, false)
        .child(state.apply(
            line,
            "artifacts-kettu-account",
            t,
            true,
            t.setting("sharing.kettu.name"),
        ))
        .child(
            setting_row(
                t,
                "artifacts-auto-publish",
                state,
                false,
                t.setting("sharing.auto.name"),
                Some(&desc),
                switch_btn(
                    t,
                    "artifacts-auto-switch",
                    status.enabled,
                    disabled,
                    cx,
                    |this, _, cx| {
                        let Some(status) = &this.live_settings.publishing.status else {
                            return;
                        };
                        this.send_publishing(
                            "setArtifactAuto",
                            json!({"value":!status.enabled}),
                            cx,
                        );
                    },
                ),
            )
            .when(!state.narrow, |el| {
                el.min_h(px(if t.zh { 72. } else { 88. }))
            }),
        );
    if status.signed_in {
        let usage = if let Some(storage) = &status.storage {
            let used = super::storage::format_storage_bytes(storage.used);
            let limit = super::storage::format_storage_bytes(storage.limit);
            let fraction = (storage.used as f32 / storage.limit.max(1) as f32).clamp(0., 1.);
            col()
                .gap(px(6.))
                .child(
                    row()
                        .gap(px(6.))
                        .when(fraction >= 1., |s| {
                            s.child(status_pill(
                                t,
                                PillTone::Warning,
                                t.setting("sharing.kettu.storageFull"),
                            ))
                        })
                        .child(label(
                            t,
                            &t.setting("sharing.kettu.storageUsed")
                                .replace("{{used}}", &used)
                                .replace("{{limit}}", &limit),
                        )),
                )
                .child(
                    div().h(px(5.)).rounded_full().bg(t.c("bg-subtle")).child(
                        div()
                            .h_full()
                            .w(gpui::relative(fraction))
                            .rounded_full()
                            .bg(t.c("control-on")),
                    ),
                )
        } else {
            label(t, t.setting("sharing.kettu.storageChecking"))
        };
        list = list.child(setting_row(
            t,
            "artifacts-kettu-storage",
            state,
            false,
            t.setting("sharing.kettu.storage"),
            None,
            usage,
        ));
    }
    col()
        .child(group_head(
            t,
            t.setting("sharing.groups.kettu"),
            None,
            None,
            None,
        ))
        .child(list)
}

fn pages(this: &Workbench, status: &Status, disabled: bool, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let state = this.settings.row_state();
    let count = status.published.len();
    let mut list = card(t, false).id("artifacts-published");
    if count == 0 {
        let message =
            if disabled && this.live.is_some() && this.live_settings.publishing.status.is_none() {
                t.setting("sharing.kettu.storageChecking")
            } else {
                t.setting("sharing.published.empty")
            };
        list = list.child(label(t, message).px(px(16.)).py(px(18.)));
    }
    for (idx, page) in status.published.iter().enumerate() {
        let is_kettu = page.target == "kettu";
        let surface = t.setting(if is_kettu {
            "sharing.published.where.kettu"
        } else {
            "sharing.published.where.cloudflare"
        });
        let url = page.url.clone();
        let key = page.key.clone();
        let copy = key.clone();
        let mut version = t
            .setting("sharing.published.version")
            .replace("{{version}}", &page.version.to_string())
            .replace("{{ago}}", &super::format_relative_ms(page.published_at, t));
        if page.other_account {
            let reason = if !is_kettu {
                "sharing.published.otherAccount"
            } else if !this.settings.use_kettu_cloud {
                "sharing.published.cloudOff"
            } else if !status.signed_in {
                "sharing.published.signedOut"
            } else {
                "sharing.published.otherKettuUnnamed"
            };
            version.push_str(" · ");
            version.push_str(t.setting(reason));
        }
        let summary = col()
            .flex_1()
            .min_w_0()
            .gap(px(4.))
            .child(
                row()
                    .gap(px(6.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.ui))
                            .text_color(t.c("shell-strong"))
                            .child(url.clone()),
                    )
                    .child(status_pill(t, PillTone::Neutral, surface)),
            )
            .child(label(t, &version));
        let controls = row()
            .gap(px(6.))
            .flex_wrap()
            .child(secondary_btn(
                t,
                ("artifacts-copy", idx),
                t.setting("sharing.published.copyLink"),
                None,
                cx,
                move |this, _, cx| {
                    this.send_publishing("copyPublished", json!({"key":copy}), cx);
                },
            ))
            .when(
                !page.other_account && (!is_kettu || this.settings.use_kettu_cloud),
                |controls| {
                    controls.child(ghost_btn(
                        t,
                        ("artifacts-unpublish", idx),
                        t.setting("sharing.published.unpublish"),
                        cx,
                        move |this, window, cx| {
                            this.confirm_unpublish(Some((key.clone(), url.clone())), window, cx)
                        },
                    ))
                },
            )
            .when(disabled, |s| s.opacity(0.5));
        let line = if state.narrow {
            col()
        } else {
            row().justify_between()
        };
        list = list.child(
            line.gap(px(10.))
                .px(px(14.))
                .py(px(12.))
                .when(idx > 0, |el| {
                    el.border_t_1().border_color(t.c("border-subtle"))
                })
                .child(summary)
                .child(controls),
        );
    }
    col()
        .child(group_head(
            t,
            t.setting("sharing.groups.published"),
            (count > 0).then_some(count),
            None,
            None,
        ))
        .child(state.apply(
            list,
            "artifacts-published",
            t,
            true,
            t.setting("sharing.groups.published"),
        ))
}

fn cloudflare(
    this: &Workbench,
    status: &Status,
    disabled: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let state = this.settings.row_state();
    let title = t.setting("sharing.groups.account");
    let mut section = col().child(group_head(t, title, None, None, None));
    if let Some(account) = status.cloudflare.as_ref() {
        let note = if account.plain_text {
            "sharing.account.plainText"
        } else {
            "sharing.account.keptConnected"
        };
        return section.child(
            card(t, false).child(setting_row(
                t,
                "artifacts-cloudflare",
                state,
                true,
                &format!("{}.workers.dev", account.subdomain),
                Some(t.setting(note)),
                row()
                    .gap(px(8.))
                    .child(status_pill(
                        t,
                        PillTone::Success,
                        t.setting("sharing.account.connected"),
                    ))
                    .child(danger_btn(
                        t,
                        "artifacts-remove-cloudflare",
                        t.setting("sharing.account.remove"),
                        false,
                        cx,
                        |this, window, cx| this.confirm_unpublish(None, window, cx),
                    )),
            )),
        );
    }
    let state_sharing = &this.live_settings.publishing;
    let field = this.settings.publishing_token.as_ref();
    let pending = state_sharing.busy.is_some();
    let valid = field.is_some_and(|field| !field.input.read(cx).value().trim().is_empty());
    let mut input = row()
        .min_w_0()
        .flex_1()
        .h(px(32.))
        .px(px(10.))
        .rounded(px(8.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-default"))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
    if let Some(field) = field {
        input = input.child(
            Input::new(&field.input)
                .disabled(disabled)
                .appearance(false)
                .bordered(false)
                .focus_bordered(false)
                .px_0()
                .py_0()
                .w_full(),
        );
    } else {
        input = input.child(label(t, t.setting("sharing.account.tokenPlaceholder")));
    }
    let connect_label = if pending {
        t.setting("sharing.account.checking")
    } else {
        t.setting("sharing.account.connect")
    };
    let mut body = col().gap(px(8.)).child(row().gap(px(8.)).child(input).when(
        state_sharing.choices.is_empty(),
        |el| {
            el.child(
                secondary_btn(
                    t,
                    "artifacts-connect",
                    connect_label,
                    None,
                    cx,
                    move |this, _, cx| {
                        if valid && !disabled {
                            this.connect_publishing(None, cx);
                        }
                    },
                )
                .when(disabled || !valid, |s| s.opacity(0.5)),
            )
        },
    ));
    if !state_sharing.choices.is_empty() {
        body = body.child(label(t, t.setting("sharing.account.chooseHint")));
        for choice in &state_sharing.choices {
            let idx = choice.index;
            let name = match &choice.subdomain {
                Some(domain) => format!("{} · {domain}.workers.dev", choice.name),
                None => format!(
                    "{} · {}",
                    choice.name,
                    t.setting("sharing.account.noSubdomain")
                ),
            };
            let available = choice.subdomain.is_some() && !disabled;
            body = body.child(
                secondary_btn(
                    t,
                    ("artifacts-cloudflare-choice", idx),
                    &name,
                    None,
                    cx,
                    move |this, _, cx| {
                        if available {
                            this.connect_publishing(Some(idx), cx);
                        }
                    },
                )
                .when(!available, |s| s.opacity(0.5)),
            );
        }
    }
    let subdomain = state_sharing.issue == Some(t.setting("sharing.account.noSubdomain"));
    body = body.child(
        row()
            .flex_wrap()
            .gap(px(8.))
            .child(
                ghost_btn(
                    t,
                    "artifacts-token-url",
                    t.setting("sharing.account.createToken"),
                    cx,
                    |_, _, cx| cx.open_url(CREATE_TOKEN),
                )
                .text_color(t.c("control-on")),
            )
            .when(subdomain, |el| {
                el.child(ghost_btn(
                    t,
                    "artifacts-dashboard",
                    t.setting("sharing.account.dashboard"),
                    cx,
                    |_, _, cx| cx.open_url(DASHBOARD),
                ))
            }),
    );
    section = section.child(card(t, false).child(setting_block_row(
        t,
        ("artifacts-cloudflare", state, true),
        (
            t.setting("sharing.account.name"),
            Some(t.setting("sharing.account.description")),
        ),
        None,
        body,
    )));
    section.child(
        label(t, t.setting("sharing.account.kept"))
            .mt(px(10.))
            .px(px(2.)),
    )
}

pub(super) fn render(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let state = &this.live_settings.publishing;
    let disabled = this.is_remote_workspace() || state.status.is_none() || state.busy.is_some();
    let empty = Status::default();
    let status = state.status.as_ref().unwrap_or(&empty);
    let mut content = col();
    if let Some(message) = state.issue {
        content = content.child(
            row()
                .mt(px(12.))
                .gap(px(8.))
                .child(label(t, message).text_color(t.c("danger")))
                .child(ghost_btn(
                    t,
                    "artifacts-retry",
                    t.setting("artifacts.retry"),
                    cx,
                    |this, _, cx| {
                        this.send_publishing("artifactSharing", json!({}), cx);
                    },
                )),
        );
    }
    if this.settings.use_kettu_cloud {
        content
            .child(account(this, status, disabled, cx))
            .child(pages(this, status, disabled, cx))
            .child(cloudflare(this, status, disabled, cx))
    } else {
        content
            .child(cloudflare(this, status, disabled, cx))
            .child(pages(this, status, disabled, cx))
    }
}
