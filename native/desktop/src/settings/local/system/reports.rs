use crate::{
    Workbench,
    settings::controls::{ghost_btn, primary_btn, secondary_btn, segmented},
    settings_live::{
        LiveDraftReportLoad,
        system::diagnostics::{Editor, PREVIEW_PAGE, Report, valid_report_id},
    },
    ui::{col, row},
};
use gpui::{ClipboardItem, Context, Div, MouseButton, div, prelude::*, px};
use gpui_component::{Disableable as _, checkbox::Checkbox, input::Textarea};
use serde_json::json;

impl Workbench {
    pub(crate) fn report_dialog(
        &self,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if !self.report_dialog_open() {
            return None;
        }
        let editor = self.live_settings.system.diagnostics.editor.as_ref()?;
        let t = self.theme;
        let title = if editor.submitted.is_some() {
            t.setting("report:submitted.title")
        } else if editor.report.is_some() {
            t.setting("report:viewContents")
        } else {
            t.setting("report:title")
        };
        let panel_width = (width - 24.).clamp(0., 520.);
        let close = t.setting("updates:close");
        let panel = col()
            .id("report-dialog")
            .role(gpui::Role::Dialog)
            .aria_label(title)
            .track_focus(&editor.focus)
            .w(px(panel_width))
            .max_h(px((height - 24.).max(0.)))
            .rounded(px(14.))
            .bg(t.c("popover"))
            .shadow(crate::ui::dialog_shadow(t))
            .text_color(t.c("shell-ink"))
            .text_size(px(t.ui))
            .line_height(px(19.))
            .overflow_hidden()
            .child(
                row()
                    .flex_none()
                    .pt(px(16.))
                    .px(px(22.))
                    .gap(px(10.))
                    .justify_between()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_size(px(t.ui + 2.))
                            .child(title),
                    )
                    .child(
                        ghost_btn(t, "report-close", "", cx, |this, window, cx| {
                            this.dismiss_report_dialog(window, cx);
                        })
                        .aria_label(close)
                        .size(px(26.))
                        .px_0()
                        .justify_center()
                        .child(crate::ui::icon(
                            "Cancel01Icon",
                            16.,
                            t.c("shell-muted"),
                        )),
                    ),
            )
            .child(
                col()
                    .id("report-dialog-body")
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(22.))
                    .pt(px(10.))
                    .pb(px(18.))
                    .child(render(self, editor, panel_width - 44., cx).flex_none()),
            );
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::black().opacity(if t.dark { 0.44 } else { 0.22 }))
                .child(
                    div()
                        .id("report-scrim")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .on_any_mouse_down(|_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.dismiss_report_dialog(window, cx);
                            cx.stop_propagation();
                        })),
                )
                .child(panel.occlude()),
        )
    }
}

fn field(t: crate::ui::Theme, title: &'static str, body: impl IntoElement) -> Div {
    col()
        .gap(px(6.))
        .child(
            div()
                .text_size(px(t.ui - 1.))
                .line_height(px(16.))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(t.c("shell-muted"))
                .child(title),
        )
        .child(body)
}

fn render(this: &Workbench, editor: &Editor, width: f32, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let diagnostics = &this.live_settings.system.diagnostics;
    let busy = diagnostics.pending.is_some();
    if let Some(id) = editor.submitted.as_deref() {
        return submitted(this, id, cx);
    }
    if let Some(report) = &editor.report {
        return contents(this, editor, report, width, cx);
    }
    let body = col().gap(px(16.));
    let ready = !busy
        && !editor.description.read(cx).is_composing()
        && !editor.description.read(cx).value().trim().is_empty();
    #[cfg(windows)]
    let ready = ready && editor.screenshot.ready_to_prepare();
    let mut ranges = vec![
        ("hour", t.setting("report:ranges.hour")),
        ("today", t.setting("report:ranges.today")),
        ("twoDays", t.setting("report:ranges.twoDays")),
    ];
    if diagnostics.status.as_ref().is_some_and(|s| s.recorded) || editor.range == "recording" {
        ranges.insert(0, ("recording", t.setting("report:ranges.span")));
    }
    let range = segmented(
        t,
        "diagnostic-range",
        editor.range,
        &ranges,
        cx,
        |this, value, _, cx| {
            if let Some(editor) = &mut this.live_settings.system.diagnostics.editor {
                editor.range = value;
                cx.notify();
            }
        },
    );
    let description = div()
        .px(px(10.))
        .py(px(8.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-default"))
        .rounded(px(8.))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            Textarea::new(&editor.description)
                .appearance(false)
                .bordered(false)
                .h(px(86.))
                .text_size(px(t.ui))
                .text_color(t.c("shell-ink")),
        );
    let mut extras = col().gap(px(8.));
    for (i, label, on) in [
        (
            0usize,
            t.setting("report:extras.titles"),
            editor.extras.titles,
        ),
        (
            1,
            t.setting("report:extras.messages"),
            editor.extras.messages,
        ),
        (2, t.setting("report:extras.verbose"), editor.extras.verbose),
    ] {
        extras = extras.child(
            Checkbox::new(("problem-report-extra", i))
                .label(label)
                .checked(on)
                .disabled(busy)
                .on_change(cx.listener(move |this, &checked, _, cx| {
                    if let Some(editor) = &mut this.live_settings.system.diagnostics.editor {
                        match i {
                            0 => editor.extras.titles = checked,
                            1 => editor.extras.messages = checked,
                            _ => editor.extras.verbose = checked,
                        }
                        cx.notify();
                    }
                })),
        );
    }
    #[cfg(windows)]
    {
        extras = extras.child(
            Checkbox::new("problem-report-screenshot")
                .label(t.setting("report:extras.screenshot"))
                .checked(editor.screenshot.checked())
                .disabled(busy)
                .on_change(cx.listener(|this, &checked, window, cx| {
                    this.toggle_report_screenshot(checked, window, cx);
                })),
        );
        if let Some(image) = editor.screenshot.preview() {
            let seen = image.bytes().clone();
            extras = extras.child(screenshot_preview(this, image, width)).child(
                row()
                    .flex_wrap()
                    .gap(px(8.))
                    .when(editor.screenshot.confirmed().is_none(), |el| {
                        el.child(secondary_btn(
                            t,
                            "problem-report-accept-image",
                            t.tr("Use this screenshot", "使用这张截图"),
                            None,
                            cx,
                            move |this, window, cx| {
                                let state = &mut this.live_settings.system.diagnostics;
                                if state.pending.is_none()
                                    && let Some(editor) = &mut state.editor
                                    && editor.report.is_none()
                                {
                                    editor.screenshot.accept(&seen);
                                    editor.focus.focus(window, cx);
                                    cx.notify();
                                }
                            },
                        ))
                    })
                    .child(ghost_btn(
                        t,
                        "problem-report-remove-image",
                        t.tr("Remove", "移除"),
                        cx,
                        |this, window, cx| this.toggle_report_screenshot(false, window, cx),
                    )),
            );
        } else if editor.screenshot.checked() {
            extras = extras.child(t.tr("Preparing preview…", "正在准备预览…"));
        }
    }
    let private = editor.extras.private();
    #[cfg(windows)]
    let private = private || editor.screenshot.checked();
    let cloud = this.settings.use_kettu_cloud && this.live.is_some() && !this.is_remote_workspace();
    let signed_in = this.live_account_signed_in();
    let note = if private {
        t.tr("Selected attachments may include personal information or code. You can review and save this report locally.", "选中的附件可能包含个人信息或代码。可以检查并在本地保存这份报告。")
    } else {
        t.tr("Includes the app version, system, settings without personal details, and activity logs for the selected time. Review the contents before sharing.",
            "包含应用版本、系统、去掉个人信息的设置和所选时间范围内的操作记录。分享前请检查内容。")
    };
    let draft_controls = &this.live_settings.agents_extra.controls;
    let draft_loading = matches!(
        draft_controls.draft_report,
        Some(LiveDraftReportLoad::Loading)
    ) || draft_controls.draft_report_token.is_some();
    let draft_ready_text = match &draft_controls.draft_report {
        Some(LiveDraftReportLoad::Ready(report)) => report.draft.clone(),
        _ => None,
    };
    let current_desc = editor.description.read(cx).value().trim().to_owned();
    let can_apply_draft = draft_ready_text
        .as_deref()
        .is_some_and(|text| !text.trim().is_empty() && text.trim() != current_desc);
    let draft_status: Option<(bool, String)> = match &draft_controls.draft_report {
        Some(LiveDraftReportLoad::Loading) => Some((
            false,
            t.tr(
                "Drafting problem summary with agent…",
                "正在由智能体起草问题描述…",
            )
            .to_owned(),
        )),
        Some(LiveDraftReportLoad::Ready(report)) => match (&report.draft, &report.agent) {
            (Some(_), Some(by)) => Some((
                false,
                match report.fallback_from.as_deref() {
                    Some(from) if t.zh => format!("由 {by} 起草（{from} 当前不可用）"),
                    Some(from) => format!("Drafted by {by} ({from} was unavailable)"),
                    None if t.zh => format!("由 {by} 起草"),
                    None => format!("Drafted by {by}"),
                },
            )),
            (Some(_), None) => Some((false, t.tr("Draft ready", "草稿已生成").to_owned())),
            (None, _) => Some((
                false,
                t.tr(
                    "No automatic draft was available.",
                    "暂无可自动生成的草稿。",
                )
                .to_owned(),
            )),
        },
        Some(LiveDraftReportLoad::Failed(err)) => Some((true, err.clone())),
        None => None,
    };
    let description_block = col().gap(px(6.)).child(description).when(
        this.live.is_some() && !this.is_remote_workspace(),
        |el| {
            el.child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(t.ui - 1.))
                            .text_color(if draft_status.as_ref().is_some_and(|(err, _)| *err) {
                                t.c("danger")
                            } else {
                                t.c("shell-muted")
                            })
                            .when_some(draft_status, |el, (_, msg)| el.child(msg)),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(6.))
                            .when(can_apply_draft, |r| {
                                r.child(secondary_btn(
                                    t,
                                    "report-apply-agent-draft",
                                    t.tr("Apply draft", "填入草稿"),
                                    None,
                                    cx,
                                    move |this, window, cx| {
                                        if !busy {
                                            this.apply_live_draft_to_report_editor(window, cx);
                                        }
                                    },
                                ))
                            })
                            .child(
                                ghost_btn(
                                    t,
                                    "report-draft-with-agent",
                                    if draft_loading {
                                        t.tr("Drafting…", "起草中…")
                                    } else {
                                        t.tr("Draft with agent", "智能体起草")
                                    },
                                    cx,
                                    move |this, _, cx| {
                                        if !busy && !draft_loading {
                                            this.request_live_draft_report(
                                                None, None, None, None, cx,
                                            );
                                        }
                                    },
                                )
                                .when(busy || draft_loading, |b| b.opacity(0.5)),
                            ),
                    ),
            )
        },
    );
    body.child(field(t, t.setting("report:what"), description_block))
        .child(field(t, t.setting("report:range"), range))
        .child(field(t, t.setting("report:extras.label"), extras))
        .child(
            div()
                .text_size(px(t.ui - 1.))
                .line_height(px(19.))
                .text_color(t.c("shell-muted"))
                .child(note),
        )
        .when(cloud && !signed_in && !private, |el| {
            el.child(
                row()
                    .flex_wrap()
                    .gap(px(6.))
                    .text_color(t.c("shell-muted"))
                    .text_size(px(t.ui - 1.))
                    .child(t.setting("report:signInToSubmit"))
                    .child(ghost_btn(
                        t,
                        "report-sign-in",
                        t.setting("report:signIn"),
                        cx,
                        |this, _, cx| this.sign_in_for_publishing(cx),
                    )),
            )
        })
        .child(
            crate::ui::test_target(row(), "report-view")
                .mt(px(16.))
                .flex_wrap()
                .gap(px(8.))
                .justify_between()
                .child(
                    ghost_btn(
                        t,
                        "report-view",
                        t.setting("report:viewContents"),
                        cx,
                        |this, window, cx| this.prepare_report(false, window, cx),
                    )
                    .when(!ready, |el| el.opacity(0.5).cursor_default()),
                )
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(8.))
                        .when(cloud && !private, |el| {
                            el.child(
                                secondary_btn(
                                    t,
                                    "report-start-submission",
                                    t.setting("report:submit"),
                                    None,
                                    cx,
                                    move |this, window, cx| {
                                        if signed_in && ready {
                                            this.submit_draft_report(window, cx)
                                        }
                                    },
                                )
                                .when(!ready || !signed_in, |el| el.opacity(0.5).cursor_default()),
                            )
                        })
                        .child(
                            primary_btn(
                                t,
                                "report-start-save",
                                t.setting("report:save"),
                                None,
                                cx,
                                |this, window, cx| this.prepare_report(true, window, cx),
                            )
                            .when(!ready, |el| el.opacity(0.5).cursor_default()),
                        ),
                ),
        )
}

fn submitted(this: &Workbench, id: &str, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let copy = id.to_owned();
    let code = id.to_owned();
    col()
        .gap(px(14.))
        .child(t.setting("report:submitted.body"))
        .child(
            div()
                .text_size(px(t.ui - 1.))
                .text_color(t.c("shell-muted"))
                .child(t.setting("report:submitted.points")),
        )
        .child(
            row()
                .gap(px(10.))
                .child(
                    div()
                        .font_family(this.settings.code_family())
                        .child(id.to_owned()),
                )
                .child(secondary_btn(
                    t,
                    "report-id-copy",
                    t.setting("report:submitted.copy"),
                    Some("Copy01Icon"),
                    cx,
                    move |this, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                        this.notice(t.setting("report:submitted.copied"), cx);
                    },
                )),
        )
        .child(
            row()
                .flex_wrap()
                .gap(px(8.))
                .justify_end()
                .child(secondary_btn(
                    t,
                    "report-open-issue",
                    t.setting("report:submitted.openIssue"),
                    Some("GithubIcon"),
                    cx,
                    move |this, _, cx| {
                        if !valid_report_id(&code) {
                            return;
                        }
                        if let Ok(mut url) =
                            url::Url::parse("https://github.com/Ariember/Kettu/issues/new")
                        {
                            url.query_pairs_mut()
                                .append_pair("template", "bug.yml")
                                .append_pair("version", env!("KETTU_APP_VERSION"))
                                .append_pair(
                                    "os",
                                    this.live_settings
                                        .system
                                        .system
                                        .as_deref()
                                        .unwrap_or(std::env::consts::OS),
                                )
                                .append_pair("logs", &format!("Problem report {code}"));
                            #[cfg(feature = "visual-tests")]
                            if let Some(requests) = &mut this.links.intercepted {
                                requests.push(url.to_string());
                                return;
                            }
                            cx.open_url(url.as_str());
                        }
                    },
                ))
                .child(primary_btn(
                    t,
                    "report-finish",
                    t.setting("updates:close"),
                    None,
                    cx,
                    |this, window, cx| {
                        this.dismiss_report_dialog(window, cx);
                    },
                )),
        )
}

fn contents(
    this: &Workbench,
    editor: &Editor,
    report: &Report,
    width: f32,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let busy = this.live_settings.system.diagnostics.pending.is_some();
    let mut files = col().gap(px(4.)).min_w_0();
    for (index, file) in report.files.iter().enumerate() {
        let name = file.path.strip_prefix("logs/").unwrap_or(&file.path);
        files = files.child(
            ghost_btn(
                t,
                ("report-file", index),
                &format!("{name}  ·  {} B", file.size),
                cx,
                move |this, _, cx| this.select_report_file(index, 0, cx),
            )
            .w_full()
            .overflow_hidden()
            .justify_start()
            .when(index == editor.selected, |el| el.bg(t.c("shell-hover"))),
        );
    }
    let mut panel = col().gap(px(10.)).flex_1().min_w_0();
    if let Some(preview) = editor.preview.as_ref() {
        let index = editor.selected;
        let offset = editor.offset;
        panel = panel
            .child(
                div()
                    .p(px(12.))
                    .rounded(px(8.))
                    .bg(t.c("bg-app"))
                    .text_size(px(t.ui - 1.))
                    .line_height(px(18.))
                    .font_family(this.settings.code_family())
                    .text_color(t.c("shell-ink"))
                    .child(preview.text.clone()),
            )
            .child(
                row()
                    .gap(px(6.))
                    .justify_end()
                    .when(offset > 0, |el| {
                        el.child(secondary_btn(
                            t,
                            "report-prev",
                            t.tr("Previous", "上一页"),
                            None,
                            cx,
                            move |this, _, cx| {
                                this.select_report_file(
                                    index,
                                    offset.saturating_sub(PREVIEW_PAGE),
                                    cx,
                                )
                            },
                        ))
                    })
                    .when(preview.more, |el| {
                        el.child(secondary_btn(
                            t,
                            "report-next",
                            t.tr("Next", "下一页"),
                            None,
                            cx,
                            move |this, _, cx| {
                                this.select_report_file(index, offset + PREVIEW_PAGE, cx)
                            },
                        ))
                    }),
            );
    } else if busy {
        panel = panel.child("…");
    }
    #[cfg(windows)]
    if report.local_only
        && report
            .files
            .get(editor.selected)
            .is_some_and(|f| f.path == "screenshot.png")
        && let Some(image) = editor.screenshot.preview()
    {
        let side = if width < 440. { width } else { width - 214. };
        panel = panel.child(screenshot_preview(this, image, side));
    }
    let layout = if width < 440. {
        col()
    } else {
        row().items_start()
    };
    let id = report.id;
    let count = report.files.len();
    let info = t
        .setting(if count == 1 && !t.zh {
            "report:files_one"
        } else {
            "report:files_other"
        })
        .replace("{{count}}", &count.to_string());
    col()
        .child(
            div()
                .mb(px(10.))
                .text_size(px(t.ui - 1.))
                .text_color(t.c("shell-muted"))
                .child(format!("{info} · {} B", report.size)),
        )
        .child(
            row()
                .gap(px(8.))
                .mb(px(14.))
                .justify_between()
                .child(secondary_btn(
                    t,
                    "report-back",
                    t.setting("report:back"),
                    None,
                    cx,
                    move |this, window, cx| {
                        let state = &mut this.live_settings.system.diagnostics;
                        if state.pending.is_none()
                            && let Some(editor) = &mut state.editor
                        {
                            editor.report = None;
                            editor.preview = None;
                            editor
                                .description
                                .update(cx, |state, cx| state.focus(window, cx));
                            this.request_diagnostics("drop", json!({"id":id}), cx);
                            cx.notify();
                        }
                    },
                ))
                .when(
                    !report.local_only
                        && this.settings.use_kettu_cloud
                        && this.live_account_signed_in()
                        && editor
                            .preview
                            .as_ref()
                            .is_some_and(|view| view.approval.is_some()),
                    |el| {
                        el.child(
                            secondary_btn(
                                t,
                                "report-submit",
                                t.setting("report:submit"),
                                None,
                                cx,
                                |this, window, cx| this.submit_report(window, cx),
                            )
                            .when(busy, |el| el.opacity(0.6).cursor_default()),
                        )
                    },
                )
                .child(
                    primary_btn(
                        t,
                        "report-save",
                        t.setting("report:save"),
                        None,
                        cx,
                        move |this, _, cx| {
                            this.request_diagnostics("archive", json!({"id":id}), cx)
                        },
                    )
                    .when(busy, |el| el.opacity(0.6).cursor_default()),
                )
                .flex_wrap(),
        )
        .child(
            layout
                .gap(px(12.))
                .child(
                    div()
                        .id("report-files")
                        .min_w_0()
                        .overflow_y_scroll()
                        .when(width >= 440., |el| el.w(px(196.)).h(px(400.)))
                        .when(width < 440., |el| el.w_full().max_h(px(136.)))
                        .child(files),
                )
                .child(
                    div()
                        .id("report-file-scroll")
                        .min_w_0()
                        .overflow_y_scroll()
                        .when(width >= 440., |el| el.flex_1().h(px(400.)))
                        .when(width < 440., |el| el.w_full().max_h(px(300.)))
                        .child(panel),
                ),
        )
}

#[cfg(windows)]
fn screenshot_preview(this: &Workbench, image: &crate::composer::ImagePreview, side: f32) -> Div {
    let t = this.theme;
    let (width, height) = image.dimensions().unwrap_or((1, 1));
    let fit = ((side - 4.).max(1.) / width as f32)
        .min(360. / height as f32)
        .min(1.);
    col()
        .gap(px(6.))
        .min_w_0()
        .text_color(t.c("shell-muted"))
        .text_size(px(t.ui - 1.))
        .child(
            gpui::img(image.image())
                .w(px(width as f32 * fit))
                .h(px(height as f32 * fit)),
        )
        .child(image.meta_label())
}
