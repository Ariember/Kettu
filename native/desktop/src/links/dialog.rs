//! The protected link prompt is painted above the workbench, including its
//! deferred menus. Keyboard focus stays with the workbench while it is open.
use gpui::{
    AnyElement, BoxShadow, Context, Div, FontWeight, HighlightStyle, MouseButton, Role, Stateful,
    StyledText, deferred, div, prelude::*, px, relative,
};
use gpui_component::tooltip::Tooltip;

use super::{Choice, Prompt};
use crate::{
    Workbench,
    linkpreview_live::Status as PreviewStatus,
    ui::{Theme, col, dialog_shadow, icon, row, test_target},
};

const INSET: f32 = 22.;

fn action(
    label: &str,
    choice: Choice,
    prompt: &Prompt,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let id = match choice {
        Choice::Copy => "link-copy",
        Choice::Preview => "link-preview",
        Choice::Remember => "link-remember",
        Choice::Cancel => "link-cancel",
        Choice::Open => "link-open",
    };
    let selected = prompt.selected == choice;
    let mut shadows = Vec::new();
    if selected {
        shadows.push(BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color")).spread_radius(px(3.)));
        shadows.push(BoxShadow::new(px(0.), px(0.), t.c("shell-card")).spread_radius(px(1.)));
    }
    if choice == Choice::Cancel {
        shadows.push(BoxShadow::new(px(0.), px(0.), t.c("border-default")).spread_radius(px(0.5)));
    }
    test_target(row(), id)
        .id(id)
        .map(|button| {
            if choice == Choice::Remember {
                button
                    .role(Role::CheckBox)
                    .aria_toggled(prompt.remember.into())
            } else {
                button.role(Role::Button)
            }
        })
        .aria_label(label.to_owned())
        .when(selected, |button| button.aria_active_descendant())
        .shadow(shadows)
        .cursor_pointer()
        .on_click(cx.listener(move |app, _, window, cx| {
            cx.stop_propagation();
            app.link_choice(choice, window, cx);
        }))
}

fn address(app: &Workbench, prompt: &Prompt, cx: &mut Context<Workbench>) -> Div {
    let t = app.theme;
    let label = if prompt.copied {
        t.tr("Copied", "已复制")
    } else {
        t.tr("Copy link", "复制链接")
    };
    let copy = action(label, Choice::Copy, prompt, t, cx)
        .size(px(28.))
        .flex_shrink_0()
        .rounded(px(7.))
        .justify_center()
        .hover(|s| s.bg(t.c("bg-hover")))
        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
        .child(icon(
            if prompt.copied {
                "Tick02Icon"
            } else {
                "Copy01Icon"
            },
            14.,
            t.c("text-secondary"),
        ));

    // Rebuild the visible address exclusively from the parsed, redacted parts.
    // Only the path may truncate. The registrable domain must stay readable.
    let start = prompt.prefix.len();
    let owner = start..start + prompt.domain.len();
    let host = format!("{}{}{}", prompt.prefix, prompt.domain, prompt.port);
    let heading = StyledText::new(host).with_highlights([(
        owner,
        HighlightStyle {
            color: Some(t.c("text-primary")),
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        },
    )]);
    let domain = row()
        .w_full()
        .min_w_0()
        .flex_wrap()
        .gap_x(px(8.))
        .gap_y(px(2.))
        .child(
            div()
                .min_w_0()
                .max_w(relative(1.))
                .whitespace_normal()
                .text_color(t.c("text-secondary"))
                .line_height(relative(1.4))
                .child(heading),
        )
        .when(prompt.first_visit, |d| {
            d.child(
                row()
                    .flex_shrink_0()
                    .h(px(18.))
                    .px(px(6.))
                    .rounded(px(5.))
                    .bg(t.c("warning-tint"))
                    .text_color(t.c("warning"))
                    .text_size(px(t.ui - 2.))
                    .line_height(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(t.tr("First visit", "首次访问")),
            )
        });
    row()
        .items_start()
        .min_w_0()
        .mt(px(14.))
        .pl(px(12.))
        .pr(px(10.))
        .py(px(12.))
        .gap(px(12.))
        .rounded(px(10.))
        .bg(t.c("bg-subtle"))
        .child(
            row()
                .justify_center()
                .size(px(32.))
                .flex_shrink_0()
                .rounded(px(10.))
                .bg(t.c("bg-surface"))
                .border(px(0.5))
                .border_color(t.c("border-default"))
                .child(icon("Globe02Icon", 16., t.c("text-secondary"))),
        )
        .child(
            col().flex_1().min_w_0().gap(px(2.)).child(domain).child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_family(app.settings.code_family())
                    .text_size(px(app.settings.code_px()))
                    .line_height(px(16.))
                    .text_color(t.c("text-tertiary"))
                    .child(prompt.rest.clone()),
            ),
        )
        .child(copy)
}

fn preview_section(app: &Workbench, prompt: &Prompt, cx: &mut Context<Workbench>) -> Option<Div> {
    if !app.can_request_link_preview(prompt) {
        return None;
    }
    let url = prompt.preview_url.as_deref()?;
    let t = app.theme;
    let status = app.live_linkpreview.status_for(prompt.session, url);

    let box_base = col()
        .w_full()
        .min_w_0()
        .mt(px(10.))
        .px(px(12.))
        .py(px(10.))
        .gap(px(6.))
        .rounded(px(8.))
        .bg(t.c("bg-subtle"))
        .border(px(0.5))
        .border_color(t.c("border-subtle"));

    let content = match status {
        None => {
            let label = t.tr("Fetch page summary", "获取页面摘要");
            let notice = t.tr(
                "Contacts this website to fetch page title and summary.",
                "点击后将联系该网站以获取页面标题和摘要。",
            );
            let btn = action(label, Choice::Preview, prompt, t, cx)
                .h(px(26.))
                .px(px(9.))
                .gap(px(6.))
                .rounded(px(7.))
                .bg(t.c("button-outline-bg"))
                .text_color(t.c("button-outline-fg"))
                .text_size(px(t.ui - 1.))
                .font_weight(FontWeight::MEDIUM)
                .hover(|s| s.bg(t.c("bg-hover")))
                .child(icon("ViewIcon", 13., t.c("text-secondary")))
                .child(label.to_owned());
            box_base
                .child(row().min_w_0().flex_wrap().gap(px(8.)).child(btn))
                .child(
                    div()
                        .min_w_0()
                        .whitespace_normal()
                        .text_size(px(t.ui - 1.))
                        .line_height(relative(1.4))
                        .text_color(t.c("text-tertiary"))
                        .child(notice),
                )
        }
        Some(PreviewStatus::Loading) => box_base.child(
            row()
                .min_w_0()
                .gap(px(7.))
                .text_size(px(t.ui - 1.))
                .text_color(t.c("text-secondary"))
                .child(icon("Globe02Icon", 13., t.c("text-tertiary")))
                .child(
                    div()
                        .min_w_0()
                        .whitespace_normal()
                        .child(t.tr("Fetching page summary…", "正在获取页面摘要…")),
                ),
        ),
        Some(PreviewStatus::Ready(preview)) => {
            let site = preview.site_name.as_deref().unwrap_or(&preview.host);
            box_base
                .child(
                    row()
                        .min_w_0()
                        .flex_wrap()
                        .gap_x(px(6.))
                        .gap_y(px(2.))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("text-tertiary"))
                                .child(site.to_owned()),
                        )
                        .when_some(preview.kind.clone(), |d, kind| {
                            d.child(
                                row()
                                    .flex_shrink_0()
                                    .h(px(16.))
                                    .px(px(5.))
                                    .rounded(px(4.))
                                    .bg(t.c("bg-surface"))
                                    .text_size(px(t.ui - 2.))
                                    .text_color(t.c("text-tertiary"))
                                    .child(kind),
                            )
                        }),
                )
                .child(
                    div()
                        .min_w_0()
                        .whitespace_normal()
                        .font_weight(FontWeight::MEDIUM)
                        .line_height(relative(1.35))
                        .text_color(t.c("text-primary"))
                        .child(preview.title.clone()),
                )
                .when_some(preview.description.clone(), |d, desc| {
                    d.child(
                        div()
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(px(t.ui - 1.))
                            .line_height(relative(1.4))
                            .text_color(t.c("text-secondary"))
                            .child(desc),
                    )
                })
        }
        Some(PreviewStatus::Unavailable) => {
            let retry_label = t.tr("Retry", "重试");
            let retry = action(retry_label, Choice::Preview, prompt, t, cx)
                .h(px(24.))
                .px(px(8.))
                .gap(px(5.))
                .rounded(px(6.))
                .bg(t.c("button-outline-bg"))
                .text_color(t.c("button-outline-fg"))
                .text_size(px(t.ui - 1.))
                .hover(|s| s.bg(t.c("bg-hover")))
                .child(icon("RefreshIcon", 12., t.c("text-secondary")))
                .child(retry_label.to_owned());
            box_base.child(
                row()
                    .min_w_0()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .whitespace_normal()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr(
                                "No page summary available for this link.",
                                "该链接暂无可用的页面摘要。",
                            )),
                    )
                    .child(retry),
            )
        }
        Some(PreviewStatus::Failed(msg)) => {
            let retry_label = t.tr("Retry", "重试");
            let retry = action(retry_label, Choice::Preview, prompt, t, cx)
                .h(px(24.))
                .px(px(8.))
                .gap(px(5.))
                .rounded(px(6.))
                .bg(t.c("button-outline-bg"))
                .text_color(t.c("button-outline-fg"))
                .text_size(px(t.ui - 1.))
                .hover(|s| s.bg(t.c("bg-hover")))
                .child(icon("RefreshIcon", 12., t.c("text-secondary")))
                .child(retry_label.to_owned());
            box_base.child(
                row()
                    .min_w_0()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        row()
                            .min_w_0()
                            .flex_1()
                            .gap(px(6.))
                            .child(icon("AlertCircleIcon", 13., t.c("danger")))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .whitespace_normal()
                                    .text_size(px(t.ui - 1.))
                                    .text_color(t.c("text-secondary"))
                                    .child(msg.clone()),
                            ),
                    )
                    .child(retry),
            )
        }
    };

    Some(content)
}

fn destination(app: &Workbench, browser: bool) -> Stateful<Div> {
    let t = app.theme;
    let handler = app.links.browser.as_ref().filter(|_| browser);
    let (id, glyph, name, hint) = if browser {
        (
            "link-browser",
            "LinkSquare02Icon",
            handler.map_or(t.tr("Default browser", "默认浏览器"), |h| {
                h.name.as_str()
            }),
            t.tr("Your own browser and sign-ins", "你自己的浏览器和登录状态"),
        )
    } else {
        (
            "link-session-browser",
            "Globe02Icon",
            t.tr("Session browser", "会话浏览器"),
            t.tr(
                "Unavailable in this local preview",
                "本地预览暂不支持会话浏览器",
            ),
        )
    };
    let card = t.c("bg-surface");
    let active = t.c("control-on");
    let dot = row()
        .size(px(16.))
        .flex_shrink_0()
        .rounded_full()
        .justify_center()
        .bg(if browser { active } else { card })
        .when(!browser, |d| {
            d.border(px(1.5)).border_color(t.c("border-strong"))
        })
        .child(div().size(px(6.)).rounded_full().bg(card));
    row()
        .id(id)
        .role(Role::RadioButton)
        .aria_label(name.to_owned())
        .aria_description(hint)
        .aria_toggled(browser.into())
        .min_w_0()
        .flex_1()
        .items_start()
        .gap(px(9.))
        .px(px(11.))
        .py(px(10.))
        .rounded(px(7.))
        .bg(if browser {
            t.c("control-on-tint")
        } else {
            card
        })
        .shadow(vec![
            BoxShadow::new(
                px(0.),
                px(0.),
                if browser {
                    active
                } else {
                    t.c("border-default")
                },
            )
            .spread_radius(px(if browser { 1.5 } else { 0.5 }))
            .inset(),
        ])
        .when(!browser, |d| d.opacity(0.4))
        .child(dot)
        .child(
            col()
                .min_w_0()
                .flex_1()
                .gap(px(2.))
                .child(
                    row()
                        .gap(px(6.))
                        .text_color(t.c("text-primary"))
                        .font_weight(FontWeight::MEDIUM)
                        .child(match handler.and_then(|handler| handler.icon.clone()) {
                            Some(image) => gpui::img(image)
                                .size(px(15.))
                                .flex_shrink_0()
                                .into_any_element(),
                            None => icon(glyph, 15., t.c("text-secondary")).into_any_element(),
                        })
                        .child(div().min_w_0().whitespace_normal().child(name.to_owned())),
                )
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .line_height(relative(1.4))
                        .text_color(t.c("text-tertiary"))
                        .whitespace_normal()
                        .child(hint),
                ),
        )
}

fn attribution(app: &Workbench, session: usize) -> Option<Div> {
    let t = app.theme;
    let title = &app.sessions.get(session)?.title;
    let (mark, agent, _) = app.session_agent_model(session);
    let start = if t.zh {
        format!("由 {agent} 写在 ")
    } else {
        format!("Written by {agent} in ")
    };
    let text = format!("{start}{title}{}", t.tr("", " 中"));
    let caption = StyledText::new(text).with_highlights([(
        start.len()..start.len() + title.len(),
        HighlightStyle {
            color: Some(t.c("text-secondary")),
            ..Default::default()
        },
    )]);
    Some(
        row()
            .mt(px(12.))
            .min_w_0()
            .gap(px(7.))
            .text_size(px(t.ui - 1.))
            .text_color(t.c("text-tertiary"))
            .child(icon(mark, 14., crate::sidebar::agent_mark_color(mark, t)))
            .child(div().flex_1().min_w_0().truncate().child(caption)),
    )
}

fn browser_label(app: &Workbench) -> &str {
    app.links.browser.as_ref().map_or(
        app.theme.tr("your default browser", "默认浏览器"),
        |h| h.name.as_str(),
    )
}

fn remember(prompt: &Prompt, app: &Workbench, cx: &mut Context<Workbench>) -> Stateful<Div> {
    let t = app.theme;
    let browser = browser_label(app);
    let label = match (t.zh, prompt.prefix.is_empty()) {
        (true, true) => format!("始终在 {browser} 中打开这个站点"),
        (true, false) => format!("始终在 {browser} 中打开 {} 的链接", prompt.domain),
        (false, true) => format!("Always open this site in {browser}"),
        (false, false) => format!("Always open {} links in {browser}", prompt.domain),
    };
    let note = t.tr(
        "Applies only until you close this window.",
        "仅在本次运行期间有效。",
    );
    let checked = prompt.remember;
    let checkbox = row()
        .size(px(16.))
        .flex_shrink_0()
        .justify_center()
        .rounded(px(4.))
        .bg(if checked {
            t.c("control-on")
        } else {
            t.c("bg-surface")
        })
        .when(!checked, |d| {
            d.border(px(1.5)).border_color(t.c("border-strong"))
        })
        .when(checked, |d| {
            d.child(icon("Tick02Icon", 11., t.c("switch-thumb")))
        });
    action(&label, Choice::Remember, prompt, t, cx)
        .aria_description(note)
        .rounded(px(4.))
        .mt(px(14.))
        .items_start()
        .min_w_0()
        .gap(px(9.))
        .child(checkbox)
        .child(
            col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_color(t.c("text-primary"))
                        .whitespace_normal()
                        .child(label),
                )
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("text-tertiary"))
                        .child(note),
                ),
        )
}

fn footer(prompt: &Prompt, app: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = app.theme;
    let browser = browser_label(app);
    let open_label = if t.zh {
        format!("在 {browser} 中打开")
    } else {
        format!("Open in {browser}")
    };
    let mut footer = row()
        .flex_wrap()
        .justify_end()
        .gap(px(6.))
        .px(px(INSET))
        .py(px(18.))
        .flex_shrink_0();
    for (choice, label) in [
        (Choice::Cancel, t.tr("Cancel", "取消")),
        (Choice::Open, open_label.as_str()),
    ] {
        let open = choice == Choice::Open;
        footer = footer.child(
            action(label, choice, prompt, t, cx)
                .h(px(26.))
                .justify_center()
                .rounded(px(7.))
                .px(px(9.))
                .text_size(px(t.ui - 1.))
                .font_weight(FontWeight::MEDIUM)
                .whitespace_nowrap()
                .bg(if open {
                    t.c("primary-from")
                } else {
                    t.c("button-outline-bg")
                })
                .text_color(if open {
                    t.c("primary-foreground")
                } else {
                    t.c("button-outline-fg")
                })
                .hover(move |s| {
                    s.bg(if open {
                        t.c("primary-hover-from")
                    } else {
                        t.c("bg-subtle")
                    })
                })
                .child(label.to_owned()),
        );
    }
    footer
}

pub(super) fn render(app: &Workbench, prompt: &Prompt, cx: &mut Context<Workbench>) -> AnyElement {
    let t = app.theme;
    let title = t.tr("Open link?", "打开链接？");
    let body = col()
        .w_full()
        .min_w_0()
        .px(px(INSET))
        .pt(px(20.))
        .child(
            div()
                .text_color(t.c("shell-ink"))
                .font_weight(FontWeight::MEDIUM)
                .line_height(px(20.))
                .child(title),
        )
        .child(address(app, prompt, cx))
        .children(preview_section(app, prompt, cx))
        .when(prompt.userinfo || prompt.first_visit, |d| {
            let note = if prompt.userinfo {
                t.tr(
                    "The text before “@” in this link is not where it goes.",
                    "链接中“@”之前的文字并不是它的去向。",
                )
            } else {
                t.tr(
                    "You haven’t opened this site from Kettu before.",
                    "你还没有从 Kettu 打开过这个站点。",
                )
            };
            d.child(
                div()
                    .mt(px(10.))
                    .whitespace_normal()
                    .text_size(px(t.ui - 1.))
                    .text_color(if prompt.userinfo {
                        t.c("danger")
                    } else {
                        t.c("text-tertiary")
                    })
                    .child(note),
            )
        })
        .child(
            row()
                .id("link-destination")
                .role(Role::RadioGroup)
                .aria_label(title)
                .mt(px(12.))
                .items_stretch()
                .gap(px(8.))
                .child(destination(app, true))
                .child(destination(app, false)),
        )
        .children(attribution(app, prompt.session))
        .when(prompt.can_remember && !prompt.userinfo, |d| {
            d.child(remember(prompt, app, cx))
        });

    let dialog = col()
        .id("link-confirm")
        .role(Role::AlertDialog)
        .aria_label(title)
        .w_full()
        .max_w(px(420.))
        .max_h(relative(1.))
        .min_w_0()
        .min_h_0()
        .rounded(px(10.))
        .shadow(dialog_shadow(t))
        .bg(t.c("shell-card"))
        .text_color(t.c("shell-ink"))
        .text_size(px(t.ui))
        .line_height(px(18.))
        .overflow_hidden()
        .child(
            div()
                .id("link-dialog-content")
                .min_h_0()
                .overflow_y_scroll()
                .child(body),
        )
        .child(footer(prompt, app, cx));

    // This is an alert. The backdrop consumes pointer input without dismissing
    // the prompt or passing a click or scroll to the conversation underneath.
    let backdrop = row()
        .id("link-dialog-backdrop")
        .absolute()
        .inset_0()
        .justify_center()
        .p(px(16.))
        .occlude()
        .bg(t.c("shell-scrim"))
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .child(dialog);
    deferred(backdrop).with_priority(200).into_any_element()
}
