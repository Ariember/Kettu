use super::*;
use crate::settings::controls::{ghost_btn, primary_btn, secondary_btn, segmented_enabled};
use crate::settings_live::format_size_bytes;
use gpui_component::input::Input;

pub(super) fn error(t: Theme, code: &str) -> &'static str {
    match code {
        "exists"=>t.tr("Choose a new filename. The existing file was left unchanged.","请另存为新文件，已有文件未更改。"),
        "signed-out"|"auth_required"=>t.setting("marketplace:redesign.publish.signInFirst"),
        "cloud-off"=>t.tr("Turn on Kettu Cloud to publish themes.","请开启 Kettu 云后再发布主题。"),
        "market-check"=>t.tr("Marketplace could not approve this package for publishing. Check your account, version and package files.",
            "市场未能通过此主题包的发布检查，请检查账号、版本和文件。"),
        "market-changed"|"conflict"=>t.tr("The theme, account or listing changed. Review it again before publishing.",
            "主题、账号或市场条目发生了变化，请重新检查后再发布。"),
        "market-publish"=>t.tr("Could not confirm publication. Check your listings before trying again.",
            "无法确认发布结果，请先检查已发布的条目，再决定是否重试。"),
        "too-large"=>t.tr("The package exceeds the size or file count limit.","主题包超过大小或文件数量限制。"),
        "invalid_request"|"invalid-field"=>t.tr("Check the theme name, version and other fields.","请检查主题名称、版本和其他字段。"),
        "reserved-name"=>t.setting("appearance.theme.errors.reserved-name"),
        _=>t.tr("Could not export this theme. Check its files and destination.","无法导出此主题，请检查主题文件和保存位置。"),
    }
}

fn text(t: Theme, value: impl Into<gpui::SharedString>) -> Div {
    div()
        .min_w_0()
        .text_size(px(t.ui - 0.5))
        .line_height(px(18.))
        .text_color(t.c("shell-muted"))
        .child(value.into())
}
fn label(t: Theme, value: impl Into<gpui::SharedString>) -> Div {
    text(t, value)
        .text_size(px(t.ui))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("shell-ink"))
}
fn field(t: Theme, title: &str, field: &form::Text, busy: bool) -> Div {
    col()
        .flex_1()
        .min_w_0()
        .gap(px(5.))
        .child(label(t, title.to_owned()))
        .child(
            row()
                .w_full()
                .h(px(34.))
                .px(px(10.))
                .rounded(px(8.))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-default"))
                .child(
                    Input::new(&field.input)
                        .appearance(false)
                        .bordered(false)
                        .focus_bordered(false)
                        .disabled(busy)
                        .px_0()
                        .py_0()
                        .w_full(),
                ),
        )
}

fn editor(t: Theme, draft: &Editor, busy: bool, cx: &mut Context<Workbench>) -> Div {
    let issue = draft.issue(cx);
    col()
        .gap(px(12.))
        .child(text(
            t,
            t.setting("marketplace:themes.tweaks.saveDialog.description"),
        ))
        .child(field(
            t,
            t.setting("marketplace:themes.tweaks.saveDialog.nameLabel"),
            &draft.name,
            busy,
        ))
        .child(field(
            t,
            t.setting("marketplace:themes.tweaks.saveDialog.authorLabel"),
            &draft.author,
            busy,
        ))
        .child(
            row()
                .gap(px(12.))
                .child(field(
                    t,
                    t.setting("marketplace:themes.tweaks.saveDialog.versionLabel"),
                    &draft.version,
                    busy,
                ))
                .child(field(
                    t,
                    t.setting("marketplace:themes.tweaks.saveDialog.licenseLabel"),
                    &draft.license,
                    busy,
                )),
        )
        .child(field(
            t,
            t.setting("marketplace:themes.tweaks.saveDialog.descriptionLabel"),
            &draft.description,
            busy,
        ))
        .when_some(issue, |el, key| {
            el.child(text(t, t.setting(key)).text_color(t.c("danger")))
        })
        .child(
            col()
                .gap(px(6.))
                .child(label(
                    t,
                    t.setting("marketplace:themes.tweaks.saveDialog.formatLabel"),
                ))
                .child(segmented_enabled(
                    t,
                    "theme-package-format",
                    draft.format,
                    &[
                        (
                            Format::Folder,
                            t.setting("marketplace:themes.tweaks.saveDialog.formatFolder"),
                        ),
                        (
                            Format::Zip,
                            t.setting("marketplace:themes.tweaks.saveDialog.formatZip"),
                        ),
                    ],
                    !busy,
                    cx,
                    |this, format, _, cx| {
                        if let Some(editor) = this
                            .settings
                            .appearance
                            .themes
                            .dialog
                            .as_mut()
                            .and_then(|d| d.editor.as_mut())
                        {
                            editor.format = format;
                            cx.notify();
                        }
                    },
                ))
                .child(text(
                    t,
                    t.setting("marketplace:themes.tweaks.saveDialog.formatHint"),
                )),
        )
}

fn review(t: Theme, form: &Review, busy: bool, cx: &mut Context<Workbench>) -> Div {
    let proposal = &form.proposal;
    let files = t
        .setting(if proposal.files.len() == 1 {
            "session:marketPublish.filesSize_one"
        } else {
            "session:marketPublish.filesSize_other"
        })
        .replace("{{count}}", &proposal.files.len().to_string())
        .replace("{{size}}", &format_size_bytes(proposal.bytes as u64));
    let mut body = col().gap(px(12.)).child(
        col()
            .gap(px(4.))
            .child(label(
                t,
                format!("{} · {}", proposal.name, proposal.version),
            ))
            .child(text(
                t,
                proposal.owner.as_ref().map_or_else(
                    || proposal.slug.clone(),
                    |owner| format!("@{owner}/{}", proposal.slug),
                ),
            ))
            .child(text(t, proposal.description.clone())),
    );
    if let Some(handle) = &form.handle {
        body = body
            .child(field(
                t,
                t.setting("session:marketPublish.publisherName"),
                handle,
                busy,
            ))
            .when(!form.valid(cx) && !form.editing(cx), |el| {
                el.child(
                    text(t, t.setting("session:marketPublish.handleInvalid"))
                        .text_color(t.c("danger")),
                )
            })
    }
    if let Some(notes) = &form.notes {
        let visibility = t.setting(match proposal.visibility.as_str() {
            "public" => "session:marketPublish.visibility.public",
            "private" => "session:marketPublish.visibility.private",
            _ => "session:marketPublish.visibility.unlisted",
        });
        body = body
            .child(text(
                t,
                format!(
                    "{} · {} · {}",
                    t.setting("session:marketPublish.visibleTo"),
                    visibility,
                    t.setting("session:marketPublish.asBefore")
                ),
            ))
            .when_some(proposal.previous.as_ref(), |el, previous| {
                el.child(label(t, format!("{previous} → {}", proposal.version)))
            })
            .child(field(
                t,
                t.setting("session:marketPublish.notesYours"),
                notes,
                busy,
            ));
    } else {
        body = body.child(
            col()
                .gap(px(5.))
                .child(label(t, t.setting("session:marketPublish.visibleTo")))
                .child(segmented_enabled(
                    t,
                    "theme-package-visibility",
                    form.visible,
                    &[
                        (true, t.setting("session:marketPublish.visibility.public")),
                        (false, t.setting("session:marketPublish.visibility.private")),
                    ],
                    !busy,
                    cx,
                    |this, visible, _, cx| {
                        if let Some(review) = this
                            .settings
                            .appearance
                            .themes
                            .dialog
                            .as_mut()
                            .and_then(|d| d.review.as_mut())
                        {
                            review.visible = visible;
                            cx.notify();
                        }
                    },
                ))
                .child(text(
                    t,
                    t.setting(if form.visible {
                        "session:marketPublish.visibilityHint.public"
                    } else {
                        "session:marketPublish.visibilityHint.private"
                    }),
                )),
        );
    }
    body.child(
        col()
            .gap(px(6.))
            .child(label(
                t,
                format!("{} · {files}", t.setting("session:marketPublish.uploads")),
            ))
            .child(
                col()
                    .gap(px(3.))
                    .p(px(10.))
                    .bg(t.c("bg-subtle"))
                    .rounded(px(8.))
                    .children(proposal.files.iter().map(|file| {
                        row()
                            .gap(px(10.))
                            .justify_between()
                            .child(text(t, file.path.clone()).flex_1())
                            .child(text(t, format_size_bytes(file.size as u64)).flex_none())
                    })),
            ),
    )
    .child(text(
        t,
        t.setting("marketplace:redesign.publish.noUploadUntilPublish"),
    ))
}

fn saved(t: Theme, data: &Saved, cx: &mut Context<Workbench>) -> Div {
    let files = t
        .setting(if data.info.files.len() == 1 {
            "marketplace:themes.tweaks.saveDialog.doneFiles_one"
        } else {
            "marketplace:themes.tweaks.saveDialog.doneFiles_other"
        })
        .replace("{{count}}", &data.info.files.len().to_string());
    let version = data
        .info
        .version
        .as_ref()
        .map(|v| format!(" · v{v}"))
        .unwrap_or_default();
    let path = data.path.clone();
    let manager = if cfg!(windows) {
        t.tr("Explorer", "资源管理器")
    } else if cfg!(target_os = "macos") {
        t.tr("Finder", "访达")
    } else {
        t.tr("Files", "文件管理器")
    };
    col()
        .gap(px(12.))
        .child(text(
            t,
            t.setting("marketplace:themes.tweaks.saveDialog.doneDescription"),
        ))
        .child(
            col()
                .p(px(12.))
                .gap(px(4.))
                .rounded(px(10.))
                .bg(t.c("bg-subtle"))
                .child(label(t, format!("{}{version}", data.info.name)))
                .child(text(t, data.path.display().to_string()))
                .child(text(
                    t,
                    format!("{files} · {}", format_size_bytes(data.info.bytes as u64)),
                )),
        )
        .child(row().child(secondary_btn(
            t,
            "theme-package-reveal",
            &t.setting("agents.showIn").replace("{{name}}", manager),
            Some("FolderOpenIcon"),
            cx,
            move |_, _, cx| cx.reveal_path(&path),
        )))
        .child(text(
            t,
            t.setting("marketplace:themes.tweaks.saveDialog.doneReadyNote"),
        ))
}

impl Workbench {
    pub(crate) fn theme_package_dialog(
        &self,
        w: f32,
        h: f32,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if self.page != Page::Marketplace || self.overlay.is_some() {
            return None;
        }
        let state = &self.settings.appearance.themes;
        let d = state.dialog.as_ref()?;
        let t = self.theme;
        let busy = state.pending.is_some() || d.local_busy;
        let mut title = t.setting("marketplace:redesign.publish.title").to_owned();
        let mut submit = t
            .setting("marketplace:redesign.publish.stepCheck")
            .to_owned();
        let mut valid = !busy && self.live.is_some() && !self.is_remote_workspace();
        let content = if let Some(data) = &d.published {
            title = t
                .setting(if data.held {
                    "marketplace:redesign.publish.doneHeldTitle"
                } else {
                    "marketplace:redesign.publish.doneLiveTitle"
                })
                .replace("{{name}}", &data.name);
            submit = t
                .setting("marketplace:redesign.publish.viewListing")
                .to_owned();
            col()
                .gap(px(10.))
                .child(label(t, format!("{} · {}", data.name, data.version)))
                .when(data.held, |el| {
                    el.child(text(t, t.setting("session:marketPublish.heldMeta")))
                })
        } else if let Some(form) = &d.review {
            submit = if form.proposal.listing_id.is_some() {
                t.setting("session:marketPublish.publishVersion")
                    .replace("{{version}}", &form.proposal.version)
            } else {
                t.setting("session:marketPublish.publish").to_owned()
            };
            valid &= form.valid(cx);
            review(t, form, busy, cx)
        } else if let Some(result) = &d.saved {
            title = t
                .setting("marketplace:themes.tweaks.saveDialog.doneTitle")
                .to_owned();
            submit = t
                .setting("marketplace:themes.tweaks.saveDialog.publishNow")
                .to_owned();
            saved(t, result, cx)
        } else if let Some(draft) = &d.editor {
            title = t
                .setting("marketplace:themes.tweaks.saveDialog.title")
                .to_owned();
            submit = t
                .setting("marketplace:themes.tweaks.saveDialog.submit")
                .to_owned();
            valid &= draft.issue(cx).is_none() && !draft.editing(cx);
            editor(t, draft, busy, cx)
        } else {
            col()
                .gap(px(8.))
                .child(label(t, d.name.clone()))
                .child(text(
                    t,
                    t.setting("marketplace:redesign.publish.noUploadUntilPublish"),
                ))
        };
        let content = col()
            .id("theme-package-body")
            .min_h_0()
            .py(px(12.))
            .px(px(20.))
            .gap(px(10.))
            .overflow_y_scroll()
            .track_scroll(&d.scroll)
            .child(content)
            .when_some(d.error.as_ref(), |el, error| {
                el.child(text(t, error.clone()).text_color(t.c("danger")))
            });
        let target = d.published.as_ref().map(|item| item.id.clone());
        let dismiss = if target.is_some() || d.saved.is_some() {
            t.tr("Done", "完成")
        } else {
            t.tr("Cancel", "取消")
        };
        let foot = row()
            .w_full()
            .px(px(20.))
            .py(px(14.))
            .flex_none()
            .gap(px(8.))
            .justify_end()
            .when(busy, |el| el.child(text(t, t.tr("Working…", "处理中…"))))
            .child(
                ghost_btn(t, "theme-package-close", dismiss, cx, |this, w, cx| {
                    this.close_theme_package(w, cx)
                })
                .when(busy, |el| el.opacity(0.5).cursor_default()),
            )
            .child(
                primary_btn(
                    t,
                    "theme-package-confirm",
                    &submit,
                    None,
                    cx,
                    move |this, w, cx| {
                        if !valid {
                            return;
                        }
                        if let Some(id) = &target {
                            this.close_theme_package(w, cx);
                            this.open_live_market_detail(
                                crate::market_live::LiveDetailTarget::Community(id.clone()),
                                cx,
                            )
                        } else {
                            this.submit_theme_package(cx)
                        }
                    },
                )
                .when(!valid, |el| el.opacity(0.5).cursor_default()),
            );
        let panel =
            crate::ui::test_target(col(), "theme-package-editor")
                .id("theme-package-dialog")
                .role(Role::Dialog)
                .aria_label(title.clone())
                .track_focus(&d.focus)
                .w(px((w - 32.).clamp(240., 552.)))
                .max_h(px((h - 42.).max(220.)))
                .rounded(px(16.))
                .font_family("Inter")
                .text_size(px(t.ui))
                .text_color(t.c("shell-ink"))
                .bg(t.c("bg-app"))
                .shadow(crate::ui::dialog_shadow(t))
                .occlude()
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    row()
                        .flex_none()
                        .px(px(20.))
                        .pt(px(18.))
                        .pb(px(4.))
                        .justify_between()
                        .child(label(t, title).text_size(px(16.)).line_height(px(22.)))
                        .child(
                            ghost_btn(t, "theme-package-dismiss", "×", cx, |this, w, cx| {
                                this.close_theme_package(w, cx)
                            })
                            .aria_label(t.tr("Close", "关闭")),
                        ),
                )
                .child(col().relative().min_h_0().w_full().child(content).child(
                    crate::ui::scrollbar("theme-package-scrollbar", &d.scroll, t),
                ))
                .child(foot);
        Some(
            row()
                .absolute()
                .inset_0()
                .justify_center()
                .child(
                    row()
                        .id("theme-package-shade")
                        .absolute()
                        .inset_0()
                        .bg(gpui::black().opacity(0.26))
                        .occlude()
                        .on_click(
                            cx.listener(|this, _, window, cx| this.close_theme_package(window, cx)),
                        ),
                )
                .child(panel),
        )
    }
}
