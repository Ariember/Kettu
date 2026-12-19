//! Compact GPUI settings views for live `Harnesses`, `Permissions`, `Storage`,
//! and `Artifacts` backed by `admin_live::State` and existing workbench services.
use gpui::{
    AnyElement, BoxShadow, Context, Div, ElementId, FontWeight, Role, SharedString, Stateful,
    Window, div, prelude::*, px,
};

use super::{
    ArtifactCapability, ArtifactConsent, ConfirmTarget, ConsentStatus, ProjectConsent,
    safe_error_message,
};
use crate::{
    Workbench,
    settings::{SectionId, SubPage},
    ui::{Theme, col, icon, row},
};

#[derive(Clone, Copy)]
pub(super) enum PillTone {
    Neutral,
    Accent,
    Success,
    Warning,
}

#[derive(Clone, Copy)]
struct RowCtx {
    t: Theme,
    narrow: bool,
    busy: bool,
    revision: u64,
}

fn safe_project_label(raw: &str, t: Theme) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return t.tr("No project", "无项目").to_owned();
    }
    if trimmed.contains('/') || trimmed.contains('\\') {
        trimmed
            .split(['/', '\\'])
            .rfind(|part| !part.is_empty())
            .unwrap_or(trimmed)
            .to_owned()
    } else {
        trimmed.to_owned()
    }
}

pub(super) use crate::settings::controls::{card, empty_state_card as state_card};
pub(super) fn group_head(
    t: Theme,
    first: bool,
    label: &str,
    count: Option<usize>,
    right: Option<AnyElement>,
) -> Div {
    if first {
        crate::settings::controls::first_group_head(t, label, count, right, None)
    } else {
        crate::settings::controls::group_head(t, label, count, right, None)
    }
}

fn button_base(t: Theme, id: impl Into<ElementId>, label: &str) -> Stateful<Div> {
    row()
        .id(id)
        .role(Role::Button)
        .aria_label(SharedString::from(label.to_owned()))
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| {
            s.shadow(vec![
                BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color"))
                    .spread_radius(px(1.5))
                    .inset(),
            ])
        })
        .cursor_pointer()
}

pub(super) fn secondary_btn(
    t: Theme,
    id: impl Into<ElementId>,
    label: &str,
    glyph: Option<&'static str>,
    disabled: bool,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    row()
        .id(id)
        .role(Role::Button)
        .aria_label(SharedString::from(label.to_owned()))
        .h(px(30.))
        .px(px(11.))
        .gap(px(6.))
        .rounded(px(7.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-default"))
        .text_size(px(t.ui - 0.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if disabled {
            t.c("shell-faint")
        } else {
            t.c("shell-ink")
        })
        .when(!disabled, |el| {
            el.focusable()
                .tab_stop(true)
                .focus_visible(|s| {
                    s.shadow(vec![
                        BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color"))
                            .spread_radius(px(1.5))
                            .inset(),
                    ])
                })
                .cursor_pointer()
                .hover(|s| s.bg(t.c("shell-hover")).border_color(t.c("border-strong")))
                .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        })
        .when_some(glyph, |el, ic| el.child(icon(ic, 14., t.c("shell-muted"))))
        .child(SharedString::from(label.to_owned()))
}

pub(super) fn ghost_btn(
    t: Theme,
    id: impl Into<ElementId>,
    label: &str,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    button_base(t, id, label)
        .h(px(26.))
        .px(px(8.))
        .rounded(px(6.))
        .text_size(px(t.ui - 1.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("shell-muted"))
        .hover(|s| s.bg(t.c("shell-hover")).text_color(t.c("shell-ink")))
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        .child(SharedString::from(label.to_owned()))
}

pub(super) fn danger_btn(
    t: Theme,
    id: impl Into<ElementId>,
    label: &str,
    filled: bool,
    disabled: bool,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    let bg = if filled {
        t.c("danger")
    } else {
        t.c("danger-tint")
    };
    let fg = if filled {
        t.c("on-fill")
    } else {
        t.c("danger")
    };
    row()
        .id(id)
        .role(Role::Button)
        .aria_label(SharedString::from(label.to_owned()))
        .h(px(30.))
        .px(px(11.))
        .gap(px(6.))
        .rounded(px(7.))
        .bg(bg)
        .border_1()
        .border_color(if filled {
            t.c("danger")
        } else {
            t.c("danger-border")
        })
        .text_size(px(t.ui - 0.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .when(disabled, |el| el.opacity(0.55))
        .when(!disabled, |el| {
            el.focusable()
                .tab_stop(true)
                .focus_visible(|s| {
                    s.shadow(vec![
                        BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color"))
                            .spread_radius(px(1.5))
                            .inset(),
                    ])
                })
                .cursor_pointer()
                .hover(|s| s.opacity(0.88))
                .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        })
        .child(SharedString::from(label.to_owned()))
}

pub(super) fn status_pill(t: Theme, tone: PillTone, label: &str) -> Div {
    let (bg, fg) = match tone {
        PillTone::Neutral => (t.c("info-tint"), t.c("shell-muted")),
        PillTone::Accent => (t.c("shell-accent-soft"), t.c("control-on")),
        PillTone::Success => (t.c("success-tint"), t.c("success")),
        PillTone::Warning => (t.c("settings-warn-bg"), t.c("settings-warn-ink")),
    };
    row()
        .h(px(22.))
        .px(px(8.))
        .rounded(px(999.))
        .bg(bg)
        .text_size(px(t.ui - 1.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .child(SharedString::from(label.to_owned()))
}

pub(super) fn setting_row(
    t: Theme,
    narrow: bool,
    first: bool,
    title: &str,
    desc: Option<&str>,
    control: impl IntoElement,
) -> Div {
    let label = col()
        .flex_1()
        .min_w_0()
        .gap(px(2.))
        .child(
            div()
                .text_size(px(t.ui))
                .line_height(px(20.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-strong"))
                .child(SharedString::from(title.to_owned())),
        )
        .when_some(desc, |el, d| {
            el.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .line_height(px(18.))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(d.to_owned())),
            )
        });
    let container = if narrow {
        col()
            .py(px(12.))
            .px(px(14.))
            .gap(px(10.))
            .child(label.w_full())
            .child(row().flex_wrap().gap(px(8.)).child(control))
    } else {
        row()
            .min_h(px(56.))
            .py(px(10.))
            .pl(px(16.))
            .pr(px(12.))
            .gap(px(20.))
            .justify_between()
            .child(label)
            .child(div().flex_shrink_0().child(control))
    };
    container.when(!first, |el| {
        el.border_t_1().border_color(t.c("border-subtle"))
    })
}

pub(super) fn banner(
    t: Theme,
    narrow: bool,
    is_error: bool,
    title: &str,
    detail: Option<&str>,
    actions: Div,
) -> Div {
    let (bg, border, fg, glyph) = if is_error {
        (
            t.c("danger-tint"),
            t.c("danger-border"),
            t.c("danger"),
            "AlertCircleIcon",
        )
    } else {
        (
            t.c("success-tint"),
            t.c("border-subtle"),
            t.c("success"),
            "CheckmarkCircle02Icon",
        )
    };
    let body = row()
        .flex_1()
        .min_w_0()
        .items_start()
        .gap(px(8.))
        .child(div().pt(px(2.)).child(icon(glyph, 15., fg)))
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(t.ui - 0.5))
                        .line_height(px(18.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(fg)
                        .child(SharedString::from(title.to_owned())),
                )
                .when_some(detail, |el, text| {
                    el.child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .line_height(px(17.))
                            .text_color(t.c("shell-ink"))
                            .child(SharedString::from(text.to_owned())),
                    )
                }),
        );
    let container = if narrow {
        col().gap(px(8.)).child(body).child(actions)
    } else {
        row()
            .gap(px(12.))
            .justify_between()
            .child(body)
            .child(actions.flex_shrink_0())
    };
    container
        .mt(px(10.))
        .px(px(14.))
        .py(px(10.))
        .rounded(px(10.))
        .bg(bg)
        .border_1()
        .border_color(border)
}

pub(super) fn render_unavailable(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let action = this
        .live
        .as_ref()
        .is_some_and(|live| live.error.is_some())
        .then(|| {
            secondary_btn(
                t,
                "live-admin-retry-host",
                t.tr("Retry", "重试"),
                Some("RefreshIcon"),
                false,
                cx,
                |this, window, cx| this.retry_live(this.active, window, cx),
            )
            .into_any_element()
        });
    state_card(
        t,
        "Settings01Icon",
        t.tr("Local service unavailable", "本机服务不可用"),
        t.tr(
            "Connect to the local Kettu service to view these settings.",
            "连接本机 Kettu 服务后即可查看这些设置。",
        ),
        action,
    )
}

pub(super) fn render_section(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    if !this.services_ready() {
        return render_unavailable(this, cx);
    }
    match this.settings.section {
        SectionId::Harnesses => render_harnesses(this, cx),
        SectionId::Permissions => render_permissions(this, cx),
        SectionId::Storage => render_storage(this, cx),
        SectionId::Artifacts => render_artifacts(this, cx),
        _ => render_unavailable(this, cx),
    }
}

fn render_harnesses(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let detected = this
        .live_admin
        .harnesses
        .data
        .as_deref()
        .unwrap_or_default();
    crate::settings::harnesses::render(this, detected, cx)
}

fn render_permissions(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    this.permission_preferences(cx)
}

pub(super) fn empty_consent(t: Theme, title: &str, detail: &str) -> Div {
    card(t, false)
        .mt(px(40.))
        .child(row().min_h(px(60.)).px(px(16.)).py(px(10.)).child(
            crate::settings::controls::row_label(t, t.setting(title), Some(t.setting(detail))),
        ))
}

fn consent_loading(t: Theme, label: &str) -> Div {
    let bar = |width| {
        div()
            .w(px(width))
            .max_w_full()
            .h(px(12.))
            .bg(t.c("shell-hover"))
            .rounded(px(4.))
    };
    card(t, false).mt(px(40.)).child(
        row()
            .min_h(px(60.))
            .px(px(16.))
            .gap(px(10.))
            .child(div().size(px(28.)).rounded(px(7.)).bg(t.c("shell-hover")))
            .child(
                col()
                    .min_w_0()
                    .flex_1()
                    .gap(px(6.))
                    .child(bar(160.))
                    .child(bar(220.)),
            )
            .child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(t.setting(label)),
            ),
    )
}

fn consent_failure(t: Theme, message: &str, retry: impl IntoElement) -> Div {
    row()
        .mt(px(40.))
        .min_h(px(48.))
        .px(px(14.))
        .py(px(10.))
        .gap(px(10.))
        .rounded(px(8.))
        .bg(t.c("danger-tint"))
        .child(icon("AlertCircleIcon", 16., t.c("danger")))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .text_size(px(t.ui - 0.5))
                .line_height(px(18.))
                .text_color(t.c("shell-ink"))
                .child(message.to_owned()),
        )
        .child(retry)
}

pub(super) fn render_project_consents_section(
    this: &Workbench,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let narrow = this.settings.narrow_page;
    let branch = &this.live_admin.project_consents;
    let busy = branch.is_busy();
    let rev = branch.revision;

    let mut section = col().when_some(
        branch.data.as_ref().filter(|items| !items.is_empty()),
        |el, items| {
            el.child(group_head(
                t,
                false,
                t.setting("projectConfig.group"),
                Some(items.len()),
                None,
            ))
        },
    );

    if let Some(name) = branch.notice.as_deref() {
        let msg = t
            .setting(if this.live_admin.project_grant {
                "projectConfig.allowedToast"
            } else {
                "projectConfig.resetToast"
            })
            .replace("{{name}}", name);
        section = section.child(banner(
            t,
            narrow,
            false,
            &msg,
            None,
            row().child(ghost_btn(
                t,
                "live-admin-dismiss-pc-notice",
                t.tr("Dismiss", "关闭"),
                cx,
                |this, _, cx| {
                    this.live_admin.project_consents.notice = None;
                    cx.notify();
                },
            )),
        ));
    }

    if let Some(code) = branch.action_error.as_deref() {
        section = section.child(banner(
            t,
            narrow,
            true,
            t.tr(
                "Could not update project permissions",
                "更新项目配置授权失败",
            ),
            Some(safe_error_message(code, t)),
            row()
                .gap(px(6.))
                .child(ghost_btn(
                    t,
                    "live-admin-dismiss-pc-err",
                    t.tr("Dismiss", "关闭"),
                    cx,
                    |this, _, cx| {
                        this.live_admin.project_consents.action_error = None;
                        cx.notify();
                    },
                ))
                .child(secondary_btn(
                    t,
                    "live-admin-refresh-pc-err",
                    t.tr("Refresh", "刷新"),
                    Some("RefreshIcon"),
                    busy,
                    cx,
                    |this, _, cx| this.refresh_admin_project_consents(cx),
                )),
        ));
    }

    let body: AnyElement = match (&branch.data, &branch.load_error) {
        (None, Some(code)) => consent_failure(
            t,
            &t.setting("projectConfig.loadFailed")
                .replace("{{error}}", safe_error_message(code, t)),
            secondary_btn(
                t,
                "live-admin-retry-pc",
                t.setting("projectConfig.retry"),
                Some("RefreshIcon"),
                busy,
                cx,
                |this, _, cx| this.refresh_admin_project_consents(cx),
            )
            .h(px(28.)),
        )
        .into_any_element(),
        (None, None) => consent_loading(t, "projectConfig.loading").into_any_element(),
        (Some(items), _) if items.is_empty() => {
            empty_consent(t, "projectConfig.emptyTitle", "projectConfig.emptyHint")
                .into_any_element()
        }
        (Some(items), _) => {
            let mut list = card(t, false);
            let ctx = RowCtx {
                t,
                narrow,
                busy,
                revision: rev,
            };
            for (idx, item) in items.iter().enumerate() {
                let line = render_project_consent_row(
                    ctx,
                    idx,
                    item,
                    branch.confirm.as_ref(),
                    branch.mutating_id(),
                    cx,
                );
                list = list.child(this.settings.row_state().apply_item(
                    line.id(("permission-project", idx)),
                    "permissions-projects",
                    t,
                    idx == 0,
                    &item.name,
                    &item.id,
                ));
            }
            list.into_any_element()
        }
    };

    section.child(body)
}

fn render_project_consent_row(
    ctx: RowCtx,
    idx: usize,
    item: &ProjectConsent,
    confirm: Option<&ConfirmTarget>,
    mutating_id: Option<&str>,
    cx: &mut Context<Workbench>,
) -> Div {
    let RowCtx {
        t,
        narrow,
        busy,
        revision,
    } = ctx;
    let confirming = confirm.is_some_and(|c| c.id == item.id && c.revision == revision);
    let this_mutating = mutating_id == Some(item.id.as_str());
    let (tone, status_label) = match item.status {
        ConsentStatus::Allowed => (PillTone::Success, t.setting("projectConfig.status.allowed")),
        ConsentStatus::Skipped => (PillTone::Warning, t.setting("projectConfig.status.skipped")),
        ConsentStatus::Mixed => (PillTone::Warning, t.setting("projectConfig.status.mixed")),
    };
    let summary = item.folder_hint.clone();

    let id_for_ask = item.id.clone();
    let label_for_ask = item.name.clone();
    let confirm_target = ConfirmTarget {
        id: item.id.clone(),
        label: item.name.clone(),
        revision,
    };

    let mut controls = row()
        .flex_wrap()
        .gap(px(6.))
        .child(status_pill(t, tone, status_label));
    if !confirming && item.status != ConsentStatus::Allowed {
        let target = confirm_target.clone();
        controls = controls.child(secondary_btn(
            t,
            ("live-admin-pc-allow", idx),
            t.setting("projectConfig.allow"),
            None,
            busy,
            cx,
            move |this, window, cx| this.review_project_grant(target.clone(), window, cx),
        ));
    }

    if confirming {
        controls = controls
            .child(
                crate::ui::test_target(row(), &format!("permission-project-cancel-{idx}")).child(
                    ghost_btn(
                        t,
                        ("live-admin-pc-cancel", idx),
                        t.tr("Cancel", "取消"),
                        cx,
                        |this, window, cx| {
                            this.settings.focus_active_nav(window, cx);
                            this.live_admin.project_consents.confirm = None;
                            cx.notify();
                        },
                    ),
                ),
            )
            .child(danger_btn(
                t,
                ("live-admin-pc-confirm", idx),
                t.tr("Confirm reset", "确认重置"),
                true,
                busy,
                cx,
                move |this, window, cx| {
                    this.settings.focus_active_nav(window, cx);
                    this.confirm_project_reset(confirm_target.clone(), cx);
                },
            ));
    } else {
        let reset =
            move |this: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>| {
                if !busy {
                    this.settings.focus_active_nav(window, cx);
                    this.request_confirm_project_reset(
                        id_for_ask.clone(),
                        label_for_ask.clone(),
                        revision,
                        cx,
                    );
                }
            };
        let label = if this_mutating {
            "…"
        } else {
            t.setting("projectConfig.reset")
        };
        let reset_button = if item.status == ConsentStatus::Allowed {
            secondary_btn(
                t,
                ("live-admin-pc-reset", idx),
                label,
                None,
                busy,
                cx,
                reset,
            )
        } else {
            ghost_btn(t, ("live-admin-pc-reset", idx), label, cx, reset)
        };
        controls = controls.child(
            crate::ui::test_target(row(), &format!("permission-project-reset-{idx}"))
                .child(reset_button),
        );
    }

    let info = row()
        .flex_1()
        .min_w_0()
        .gap(px(10.))
        .child(icon("Folder01Icon", 20., t.c("shell-muted")))
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .truncate()
                        .text_size(px(t.ui))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-strong"))
                        .child(SharedString::from(item.name.clone())),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(t.ui - 1.5))
                        .text_color(t.c("shell-muted"))
                        .child(SharedString::from(summary)),
                ),
        );

    if narrow {
        col()
            .px(px(14.))
            .py(px(12.))
            .gap(px(10.))
            .child(info.w_full())
            .child(controls)
    } else {
        row()
            .min_h(px(56.))
            .pl(px(16.))
            .pr(px(12.))
            .py(px(10.))
            .gap(px(12.))
            .justify_between()
            .child(info)
            .child(controls.flex_shrink_0())
    }
}

pub(super) fn render_artifact_consents_section(
    this: &Workbench,
    first: bool,
    scope: usize,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let narrow = this.settings.narrow_page;
    let branch = &this.live_admin.artifact_consents;
    let busy = branch.is_busy();
    let rev = branch.revision;

    let mut section = col().when_some(
        branch.data.as_ref().filter(|items| !items.is_empty()),
        |el, items| {
            el.child(group_head(
                t,
                first,
                t.setting("artifacts.group"),
                Some(items.len()),
                None,
            ))
        },
    );

    if let Some(title) = branch.notice.as_deref() {
        let msg = t.setting("artifacts.revoked").replace("{{title}}", title);
        section = section.child(banner(
            t,
            narrow,
            false,
            &msg,
            None,
            row().child(ghost_btn(
                t,
                ("live-admin-dismiss-ac-notice", scope),
                t.tr("Dismiss", "关闭"),
                cx,
                |this, _, cx| {
                    this.live_admin.artifact_consents.notice = None;
                    cx.notify();
                },
            )),
        ));
    }

    if let Some(code) = branch.action_error.as_deref() {
        section = section.child(banner(
            t,
            narrow,
            true,
            t.tr("Could not revoke artifact permissions", "撤销产物权限失败"),
            Some(safe_error_message(code, t)),
            row()
                .gap(px(6.))
                .child(ghost_btn(
                    t,
                    ("live-admin-dismiss-ac-err", scope),
                    t.tr("Dismiss", "关闭"),
                    cx,
                    |this, _, cx| {
                        this.live_admin.artifact_consents.action_error = None;
                        cx.notify();
                    },
                ))
                .child(secondary_btn(
                    t,
                    ("live-admin-refresh-ac-err", scope),
                    t.tr("Refresh", "刷新"),
                    Some("RefreshIcon"),
                    busy,
                    cx,
                    |this, _, cx| this.refresh_admin_artifact_consents(cx),
                )),
        ));
    }

    let body: AnyElement = match (&branch.data, &branch.load_error) {
        (None, Some(code)) => consent_failure(
            t,
            &t.setting("artifacts.loadFailed")
                .replace("{{error}}", safe_error_message(code, t)),
            secondary_btn(
                t,
                ("live-admin-retry-ac", scope),
                t.setting("artifacts.retry"),
                Some("RefreshIcon"),
                busy,
                cx,
                |this, _, cx| this.refresh_admin_artifact_consents(cx),
            )
            .h(px(28.)),
        )
        .into_any_element(),
        (None, None) => consent_loading(t, "artifacts.loading").into_any_element(),
        (Some(items), _) if items.is_empty() => {
            empty_consent(t, "artifacts.emptyTitle", "artifacts.emptyHint").into_any_element()
        }
        (Some(items), _) => {
            let mut list = card(t, false);
            let ctx = RowCtx {
                t,
                narrow,
                busy,
                revision: rev,
            };
            for (idx, item) in items.iter().enumerate() {
                list = list.child(render_artifact_consent_row(
                    ctx,
                    scope,
                    idx,
                    item,
                    branch.confirm.as_ref(),
                    branch.mutating_id(),
                    cx,
                ));
            }
            list.into_any_element()
        }
    };

    section.child(body)
}

fn render_artifact_consent_row(
    ctx: RowCtx,
    scope: usize,
    idx: usize,
    item: &ArtifactConsent,
    confirm: Option<&ConfirmTarget>,
    mutating_id: Option<&str>,
    cx: &mut Context<Workbench>,
) -> Div {
    let RowCtx {
        t,
        narrow,
        busy,
        revision,
    } = ctx;
    let confirming = confirm.is_some_and(|c| c.id == item.id && c.revision == revision);
    let this_mutating = mutating_id == Some(item.id.as_str());

    let mut controls = row().flex_wrap().gap(px(6.));
    for cap in &item.capabilities {
        let label = match cap {
            ArtifactCapability::Files => t.setting("artifacts.files").to_owned(),
            ArtifactCapability::Sample => t.setting("artifacts.sample").replace(
                "{{agent}}",
                item.agent
                    .as_deref()
                    .unwrap_or_else(|| t.setting("artifacts.yourAgent")),
            ),
        };
        controls = controls.child(status_pill(t, PillTone::Neutral, &label));
    }

    let id_for_ask = item.id.clone();
    let label_for_ask = item.title.clone();
    let confirm_target = ConfirmTarget {
        id: item.id.clone(),
        label: item.title.clone(),
        revision,
    };
    let cancel_key = if scope == 0 {
        "live-admin-ac-cancel-perm"
    } else {
        "live-admin-ac-cancel-art"
    };
    let confirm_key = if scope == 0 {
        "live-admin-ac-confirm-perm"
    } else {
        "live-admin-ac-confirm-art"
    };
    let revoke_key = if scope == 0 {
        "live-admin-ac-revoke-perm"
    } else {
        "live-admin-ac-revoke-art"
    };

    if confirming {
        controls = controls
            .child(ghost_btn(
                t,
                (cancel_key, idx),
                t.tr("Cancel", "取消"),
                cx,
                |this, _, cx| {
                    this.live_admin.artifact_consents.confirm = None;
                    cx.notify();
                },
            ))
            .child(danger_btn(
                t,
                (confirm_key, idx),
                t.tr("Confirm revoke", "确认撤销"),
                true,
                busy,
                cx,
                move |this, _, cx| this.confirm_artifact_revoke(confirm_target.clone(), cx),
            ));
    } else {
        controls = controls.child(danger_btn(
            t,
            (revoke_key, idx),
            if this_mutating {
                t.tr("Revoking…", "撤销中…")
            } else {
                t.tr("Revoke", "撤销")
            },
            false,
            busy,
            cx,
            move |this, _, cx| {
                this.request_confirm_artifact_revoke(
                    id_for_ask.clone(),
                    label_for_ask.clone(),
                    revision,
                    cx,
                );
            },
        ));
    }

    let info = row()
        .flex_1()
        .min_w_0()
        .gap(px(10.))
        .child(icon("StackStarIcon", 16., t.c("shell-muted")))
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .truncate()
                        .text_size(px(t.ui))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-strong"))
                        .child(SharedString::from(item.title.clone())),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(t.ui - 1.5))
                        .text_color(t.c("shell-muted"))
                        .child(SharedString::from(item.project_label.clone())),
                ),
        );

    let line = if narrow {
        col()
            .px(px(14.))
            .py(px(12.))
            .gap(px(10.))
            .child(info.w_full())
            .child(controls)
    } else {
        row()
            .min_h(px(56.))
            .pl(px(16.))
            .pr(px(12.))
            .py(px(10.))
            .gap(px(12.))
            .justify_between()
            .child(info)
            .child(controls.flex_shrink_0())
    };
    line.when(idx > 0, |el| {
        el.border_t_1().border_color(t.c("border-subtle"))
    })
}

fn render_artifacts(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    this.artifact_preferences(cx)
}

fn render_storage(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    if this.settings.subpage == Some(SubPage::ArchivedSessions) {
        if this.is_remote_workspace() {
            render_archived_subpage(this, cx)
        } else {
            super::archive::render(this, cx)
        }
    } else {
        this.storage_preferences(cx)
    }
}

fn render_archived_subpage(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let narrow = this.settings.narrow_page;
    let live = this.live.as_ref().unwrap();
    let archives = &live.archives;
    let page = archives.page;
    let pending = archives.pending.is_some();
    let failed = !pending && archives.failed;

    let pager = row()
        .gap(px(6.))
        .when(page > 0, |el| {
            el.child(secondary_btn(
                t,
                "live-admin-arch-prev",
                t.tr("Previous", "上一页"),
                Some("ArrowLeft01Icon"),
                pending,
                cx,
                move |this, _, cx| this.load_archives(page - 1, cx),
            ))
        })
        .when(archives.more, |el| {
            el.child(secondary_btn(
                t,
                "live-admin-arch-next",
                t.tr("Next", "下一页"),
                Some("ArrowRight01Icon"),
                pending,
                cx,
                move |this, _, cx| this.load_archives(page + 1, cx),
            ))
        })
        .child(secondary_btn(
            t,
            "live-admin-arch-refresh",
            if pending {
                t.tr("Loading…", "加载中…")
            } else {
                t.tr("Refresh", "刷新")
            },
            Some("RefreshIcon"),
            pending,
            cx,
            move |this, _, cx| this.load_archives(page, cx),
        ));

    let body: AnyElement = if pending {
        state_card(
            t,
            "Archive01Icon",
            t.tr("Loading archived sessions…", "正在载入已归档会话…"),
            t.tr(
                "Loading restorable archived sessions on this computer.",
                "正在加载可恢复的已归档会话。",
            ),
            None,
        )
        .into_any_element()
    } else if failed {
        state_card(
            t,
            "AlertCircleIcon",
            t.tr("Could not load archived sessions", "未能载入已归档会话"),
            t.tr(
                "Could not read this page of archived sessions.",
                "未能读取当前页的已归档会话。",
            ),
            Some(
                secondary_btn(
                    t,
                    "live-admin-arch-retry",
                    t.tr("Retry", "重试"),
                    Some("RefreshIcon"),
                    false,
                    cx,
                    move |this, _, cx| this.load_archives(page, cx),
                )
                .into_any_element(),
            ),
        )
        .into_any_element()
    } else if archives.ids.is_empty() {
        state_card(
            t,
            "Archive01Icon",
            if page > 0 || archives.more {
                t.tr("No restorable sessions on this page", "本页暂无可恢复会话")
            } else {
                t.setting("archived.emptyTitle")
            },
            t.setting("archived.emptyHint"),
            None,
        )
        .into_any_element()
    } else {
        let mut list = card(t, false);
        for (pos, &session_id) in archives.ids.iter().enumerate() {
            let Some(session) = this.sessions.get(session_id) else {
                continue;
            };
            let title = if session.title.trim().is_empty() {
                t.tr("Untitled session", "未命名会话").to_owned()
            } else {
                session.title.clone()
            };
            let project = safe_project_label(live.project_name(&session.project), t);
            let restoring = session.live.changing();
            let info = row()
                .flex_1()
                .min_w_0()
                .gap(px(10.))
                .child(icon(
                    if matches!(
                        session.agent,
                        "ClaudeMark" | "CodexMark" | "OpenCodeMark" | "AntigravityMark"
                    ) {
                        session.agent
                    } else {
                        "ComputerTerminal01Icon"
                    },
                    16.,
                    t.c("shell-ink"),
                ))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(t.ui))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("shell-strong"))
                                .child(SharedString::from(title)),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(t.ui - 1.5))
                                .text_color(t.c("shell-muted"))
                                .child(SharedString::from(project)),
                        ),
                );
            let restore_btn = secondary_btn(
                t,
                ("live-admin-arch-restore", session_id),
                if restoring {
                    t.tr("Restoring…", "恢复中…")
                } else {
                    t.tr("Restore", "恢复")
                },
                None,
                restoring,
                cx,
                move |this, _, cx| this.restore_live_session(session_id, cx),
            );
            let line = if narrow {
                col()
                    .px(px(14.))
                    .py(px(12.))
                    .gap(px(8.))
                    .child(info.w_full())
                    .child(restore_btn)
            } else {
                row()
                    .min_h(px(54.))
                    .pl(px(16.))
                    .pr(px(12.))
                    .py(px(10.))
                    .gap(px(12.))
                    .justify_between()
                    .child(info)
                    .child(restore_btn.flex_shrink_0())
            };
            list = list.child(line.when(pos > 0, |el| {
                el.border_t_1().border_color(t.c("border-subtle"))
            }));
        }
        list.into_any_element()
    };

    let count = this
        .live_admin
        .storage_stats
        .data
        .as_ref()
        .map(|stats| stats.total)
        .filter(|total| *total > 0)
        .unwrap_or(archives.ids.len());
    let section = col()
        .child(group_head(
            t,
            true,
            t.setting("archived.sessionsHeading"),
            Some(count),
            Some(pager.into_any_element()),
        ))
        .child(body);
    this.archive_preferences(section, cx)
}
