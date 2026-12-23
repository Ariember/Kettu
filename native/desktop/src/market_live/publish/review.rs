//! Publish Review page: Edit/Preview mode, automated checks, theme checks,
//! multi-package candidate selection, legacy plugin conversion, and file/diff inspection.

use gpui::prelude::*;
use gpui::{AnyElement, Context, Div, FontWeight, ObjectFit, SharedString, Window, div, img, px};
use serde_json::json;

use crate::Workbench;
use crate::catalog::widgets::{
    BtnSize, BtnVariant, PillTone, button_base, card_surface, kettu_input, kettu_textarea,
    status_pill, ui_medium,
};
use crate::ui::{Theme, col, icon, row};

use super::{
    ActiveDialog, ActiveView, LISTING_ABOUT_MAX, LISTING_CATEGORIES_MAX, LISTING_EXAMPLES_MAX,
    LISTING_LINE_MAX, LISTING_NAME_MAX, LISTING_NOTES_MAX, LISTING_SCREENSHOTS_MAX,
    PUBLISH_CATEGORIES, ReviewMode, ReviewState, WireMineListing, WirePluginConversion,
    WirePublishAsk, WirePublishFlow, WirePublishProblem, WriteListingTextArgs, category_label,
    format_bytes, kind_label, language_label, line_chars, parse_example_lines, valid_https_url,
    valid_license_id, valid_one_line, visibility_label,
};

struct ReviewEditInputs<'a> {
    orig_lang: &'a str,
    is_first: bool,
    name_in: &'a gpui::Entity<gpui_component::input::InputState>,
    desc_in: &'a gpui::Entity<gpui_component::input::InputState>,
    about_in: &'a gpui::Entity<gpui_component::input::TextareaState>,
    notes_in: &'a gpui::Entity<gpui_component::input::TextareaState>,
    examples_in: &'a gpui::Entity<gpui_component::input::TextareaState>,
    homepage_in: &'a gpui::Entity<gpui_component::input::InputState>,
    license_in: &'a gpui::Entity<gpui_component::input::InputState>,
    cur_name: &'a str,
    cur_desc: &'a str,
    cur_about: &'a str,
    cur_notes: &'a str,
    cur_examples: &'a [String],
    cur_homepage: &'a str,
    cur_license: &'a str,
    name_ok: bool,
    desc_ok: bool,
}

struct ReviewPreviewData<'a> {
    cur_name: &'a str,
    cur_desc: &'a str,
    cur_about: &'a str,
    cur_examples: &'a [String],
    cur_homepage: &'a str,
    cur_license: &'a str,
    visibility: &'a str,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CheckTone {
    Ok,
    Bad,
    Info,
    Wait,
}

struct CheckRow {
    tone: CheckTone,
    title: String,
    lines: Vec<String>,
    mono: bool,
}

fn build_check_rows(
    ask: &WirePublishAsk,
    problems: &[WirePublishProblem],
    t: Theme,
) -> Vec<CheckRow> {
    let lines_for = |check_key: &str| -> Vec<String> {
        problems
            .iter()
            .filter(|p| p.check.as_deref() == Some(check_key))
            .map(|p| match &p.path {
                Some(path) => format!("{path}: {}", p.message),
                None => p.message.clone(),
            })
            .collect()
    };
    let unfiled: Vec<String> = problems
        .iter()
        .filter(|p| p.check.is_none())
        .map(|p| match &p.path {
            Some(path) => format!("{path}: {}", p.message),
            None => p.message.clone(),
        })
        .collect();

    let mut rows = Vec::new();
    let push_check = |rows: &mut Vec<CheckRow>, key: &str, title: String, ok_line: String| {
        let failed = lines_for(key);
        if failed.is_empty() {
            rows.push(CheckRow {
                tone: CheckTone::Ok,
                title,
                lines: vec![ok_line],
                mono: false,
            });
        } else {
            rows.push(CheckRow {
                tone: CheckTone::Bad,
                title,
                lines: failed,
                mono: false,
            });
        }
    };

    push_check(
        &mut rows,
        "manifest",
        ask.manifest
            .clone()
            .unwrap_or_else(|| t.tr("Manifest", "清单校验").to_owned()),
        t.tr("Manifest fields valid", "清单字段完整有效").to_owned(),
    );
    push_check(
        &mut rows,
        "secrets",
        t.tr("Secret scan", "敏感凭据扫描").to_owned(),
        if t.zh {
            format!("已扫描 {} 个文件，未发现凭据泄露", ask.files.len())
        } else {
            format!("Scanned {} files, no secrets found", ask.files.len())
        },
    );
    push_check(
        &mut rows,
        "paths",
        t.tr("File paths", "文件路径安全").to_owned(),
        t.tr("All file paths are safe", "全部文件路径合法安全")
            .to_owned(),
    );

    let mut runs = ask.runs.clone();
    if let Some(entry) = &ask.plugin_script_entry {
        runs.push(entry.clone());
    }
    if runs.is_empty() {
        rows.push(CheckRow {
            tone: CheckTone::Ok,
            title: t.tr("Runs no local commands", "不执行本地命令").to_owned(),
            lines: Vec::new(),
            mono: false,
        });
    } else {
        rows.push(CheckRow {
            tone: CheckTone::Info,
            title: t
                .tr("Commands & scripts declared", "声明的命令与脚本")
                .to_owned(),
            lines: runs,
            mono: true,
        });
    }

    push_check(
        &mut rows,
        "limits",
        t.tr("Package limits", "包体与文件数限制").to_owned(),
        if t.zh {
            format!("{} 个文件 · {}", ask.files.len(), format_bytes(ask.bytes))
        } else {
            format!("{} files · {}", ask.files.len(), format_bytes(ask.bytes))
        },
    );

    if !unfiled.is_empty() {
        rows.push(CheckRow {
            tone: CheckTone::Bad,
            title: t.tr("Other problems", "其他问题").to_owned(),
            lines: unfiled,
            mono: false,
        });
    }

    rows.push(CheckRow {
        tone: CheckTone::Wait,
        title: t.tr("Marketplace safety scan", "市场安全扫描").to_owned(),
        lines: vec![
            t.tr(
                "Runs automatically when published",
                "提交发布时由服务端自动执行",
            )
            .to_owned(),
        ],
        mono: false,
    });

    rows.sort_by_key(|r| r.tone != CheckTone::Bad);
    rows
}

fn render_conversion_card(conv: &WirePluginConversion, t: Theme) -> Div {
    let mut card = card_surface(t)
        .p(px(14.))
        .gap(px(8.))
        .border_color(t.c("tone-amber-edge"))
        .child(
            row()
                .gap(px(8.))
                .child(icon("PlugSocketIcon", 15., t.c("shell-ink")))
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("shell-ink"))
                        .child(if t.zh {
                            format!("已从 {} 插件转换为 Kettu 插件", conv.from)
                        } else {
                            format!("Converted from {} plugin to Kettu plugin", conv.from)
                        }),
                ),
        );

    if !conv.carried.is_empty() {
        let mut carried = row().gap(px(6.)).flex_wrap();
        for g in &conv.carried {
            carried = carried.child(status_pill(
                t,
                format!("{}: {}", g.label, g.items.len()),
                PillTone::Ok,
            ));
        }
        card = card.child(carried);
    }
    if !conv.left_out.is_empty() {
        let mut list = col().gap(px(4.));
        for item in &conv.left_out {
            list = list.child(
                div()
                    .text_size(px(12.))
                    .text_color(t.c("tone-amber"))
                    .child(format!("• [{}] {}: {}", item.kind, item.name, item.message)),
            );
        }
        card = card.child(list);
    }
    if !conv.notes.is_empty() {
        let mut notes = col().gap(px(3.));
        for note in &conv.notes {
            notes = notes.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("shell-muted"))
                    .child(format!("{}: {}", note.name, note.message)),
            );
        }
        card = card.child(notes);
    }
    card
}

impl Workbench {
    pub(super) fn render_publish_review(
        &mut self,
        narrow: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let Some(review) = self.live_market.publish.review.clone() else {
            return col()
                .gap(px(14.))
                .child(
                    button_base(
                        "pub-rev-back-empty",
                        t.tr("Back to Published", "返回我的发布"),
                        Some("ArrowLeft01Icon"),
                        BtnVariant::Ghost,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_market.publish.view = ActiveView::List;
                        cx.notify();
                    })),
                )
                .child(
                    card_surface(t).p(px(20.)).child(
                        div()
                            .text_size(px(13.))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr("This publish session is closed.", "当前发布流程已结束。")),
                    ),
                )
                .into_any_element();
        };

        let flow = &review.flow;
        let checking = self.live_market.publish.is_checking();
        let name_in = self.publish_name_input(window, cx);
        let desc_in = self.publish_desc_input(window, cx);
        let about_in = self.publish_about_input(window, cx);
        let notes_in = self.publish_notes_input(window, cx);
        let examples_in = self.publish_examples_input(window, cx);
        let homepage_in = self.publish_homepage_input(window, cx);
        let license_in = self.publish_license_input(window, cx);

        let cur_name = name_in.read(cx).value().to_string();
        let cur_desc = desc_in.read(cx).value().to_string();
        let cur_about = about_in.read(cx).value().to_string();
        let cur_notes = notes_in.read(cx).value();
        let cur_examples = parse_example_lines(examples_in.read(cx).value().as_ref());
        let cur_homepage = homepage_in.read(cx).value().trim().to_owned();
        let cur_license = license_in.read(cx).value().trim().to_owned();

        let existing_listing = flow
            .ask
            .as_ref()
            .and_then(|a| a.listing_id.as_deref())
            .and_then(|id| self.live_market.publish.listing(id))
            .cloned();
        if let Some(listing) = existing_listing.as_ref()
            && !listing.screenshots.is_empty()
        {
            self.ensure_screenshots_loaded(&listing.screenshots, cx);
        }

        let is_first = flow.ask.as_ref().is_some_and(|a| a.listing_id.is_none());
        let orig_lang = existing_listing
            .as_ref()
            .and_then(|l| l.language.clone())
            .or_else(|| flow.ask.as_ref().map(|a| a.language.clone()))
            .unwrap_or_else(|| "en".to_owned());
        let is_orig_lang = review.active_language.eq_ignore_ascii_case(&orig_lang);
        let (orig_name_check, orig_desc_check) = if is_orig_lang {
            (cur_name.clone(), cur_desc.clone())
        } else {
            review
                .locale_edits
                .get(&orig_lang)
                .cloned()
                .unwrap_or_else(|| {
                    flow.ask
                        .as_ref()
                        .map(|a| (a.name.clone(), a.description.clone()))
                        .unwrap_or_default()
                })
        };
        let name_ok = !is_first || valid_one_line(&orig_name_check, None, LISTING_NAME_MAX);
        let desc_ok = !is_first || valid_one_line(&orig_desc_check, None, LISTING_LINE_MAX);
        let category_ok = !is_first
            || !flow.ask.as_ref().is_some_and(|a| a.category_required)
            || !review.categories.is_empty();
        let examples_ok = !is_first || cur_examples.len() <= LISTING_EXAMPLES_MAX;
        let homepage_ok = !is_first || valid_https_url(&cur_homepage);
        let license_ok = !is_first || valid_license_id(&cur_license);
        let blocking_count = flow.problems.len()
            + usize::from(!name_ok)
            + usize::from(!desc_ok)
            + usize::from(!category_ok)
            + usize::from(!examples_ok)
            + usize::from(!homepage_ok)
            + usize::from(!license_ok);
        let can_publish = flow.ask.is_some() && !flow.published && blocking_count == 0 && !checking;

        // Top publish bar
        let flow_id_close = flow.flow_id.clone();
        let flow_id_recheck = flow.flow_id.clone();
        let title_text = flow
            .ask
            .as_ref()
            .map(|a| {
                if is_first && !cur_name.trim().is_empty() {
                    cur_name.trim().to_owned()
                } else {
                    a.name.clone()
                }
            })
            .unwrap_or_else(|| {
                if flow.label.is_empty() {
                    t.tr("Publish package", "发布扩展包").to_owned()
                } else {
                    flow.label.clone()
                }
            });

        let state_pill = if flow.published {
            status_pill(t, t.tr("Published", "已发布"), PillTone::Ok)
        } else if blocking_count > 0 {
            status_pill(
                t,
                if t.zh {
                    format!("还差 {blocking_count} 项")
                } else {
                    format!("{blocking_count} left")
                },
                PillTone::Warn,
            )
        } else if flow.ask.is_some() {
            status_pill(t, t.tr("Ready to publish", "可以发布"), PillTone::Ok)
        } else {
            status_pill(t, t.tr("Inspecting", "检查中"), PillTone::Info)
        };

        let top_bar = card_surface(t).p(px(12.)).child(
            row()
                .w_full()
                .justify_between()
                .gap(px(10.))
                .flex_wrap()
                .child(
                    row()
                        .gap(px(10.))
                        .child(
                            button_base(
                                "pub-rev-cancel",
                                t.tr("Cancel", "取消"),
                                Some("ArrowLeft01Icon"),
                                BtnVariant::Ghost,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    let should_close = this
                                        .live_market
                                        .publish
                                        .review
                                        .as_ref()
                                        .is_some_and(|r| r.flow.flow_id == flow_id_close);
                                    if should_close {
                                        this.live_market.publish.review = None;
                                        this.send_publish_close_flow(
                                            flow_id_close.clone(),
                                            "cancel",
                                            cx,
                                        );
                                    }
                                    this.live_market.publish.view = ActiveView::List;
                                    cx.notify();
                                },
                            )),
                        )
                        .child(
                            col()
                                .gap(px(2.))
                                .child(
                                    row().gap(px(8.)).child(state_pill).child(
                                        div()
                                            .text_size(px(14.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.c("shell-ink"))
                                            .child(title_text.clone()),
                                    ),
                                )
                                .child(
                                    div()
                                        .font_family("JetBrains Mono")
                                        .text_size(px(11.))
                                        .text_color(t.c("shell-faint"))
                                        .child(flow.label.clone()),
                                ),
                        ),
                )
                .child(
                    row()
                        .gap(px(6.))
                        .flex_wrap()
                        .when(flow.ask.is_some(), |el| {
                            el.child(
                                button_base(
                                    "pub-mode-edit",
                                    t.tr("Edit", "编辑"),
                                    Some("PencilEdit02Icon"),
                                    if review.mode == ReviewMode::Edit {
                                        BtnVariant::Secondary
                                    } else {
                                        BtnVariant::Ghost
                                    },
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        if let Some(r) = this.live_market.publish.review.as_mut() {
                                            r.mode = ReviewMode::Edit;
                                            cx.notify();
                                        }
                                    },
                                )),
                            )
                            .child(
                                button_base(
                                    "pub-mode-preview",
                                    t.tr("Preview", "预览"),
                                    Some("ViewIcon"),
                                    if review.mode == ReviewMode::Preview {
                                        BtnVariant::Secondary
                                    } else {
                                        BtnVariant::Ghost
                                    },
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        if let Some(r) = this.live_market.publish.review.as_mut() {
                                            r.mode = ReviewMode::Preview;
                                            cx.notify();
                                        }
                                    },
                                )),
                            )
                        })
                        .when(
                            !flow.staged && flow.ask.is_some() && !flow.published,
                            |el| {
                                el.child(
                                    button_base(
                                        "pub-rev-save-draft",
                                        t.tr("Save draft", "保存草稿"),
                                        None,
                                        BtnVariant::Ghost,
                                        BtnSize::Sm,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, window, cx| {
                                            this.request_publish_save_draft_edits(window, cx);
                                        },
                                    )),
                                )
                            },
                        )
                        .child(
                            button_base(
                                "pub-rev-recheck",
                                t.tr("Re-check", "重新检查"),
                                Some("RefreshIcon"),
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.request_publish_recheck(flow_id_recheck.clone(), cx);
                                },
                            )),
                        )
                        .when(flow.ask.is_some(), |el| {
                            el.child(
                                button_base(
                                    "pub-rev-open-confirm",
                                    if is_first {
                                        t.tr("Publish…", "发布…")
                                    } else {
                                        t.tr("Publish version…", "发布新版本…")
                                    },
                                    Some("Upload01Icon"),
                                    if can_publish {
                                        BtnVariant::Primary
                                    } else {
                                        BtnVariant::Secondary
                                    },
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(can_publish, |btn| {
                                    btn.on_click(cx.listener(|this, _, _, cx| {
                                        this.live_market.publish.dialog =
                                            Some(ActiveDialog::PublishConfirm { error: None });
                                        cx.notify();
                                    }))
                                }),
                            )
                        }),
                ),
        );

        let mut root = col().gap(px(16.)).child(top_bar);

        if let Some(err) = &review.error {
            root = root.child(
                row()
                    .gap(px(8.))
                    .p(px(12.))
                    .rounded(px(9.))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .child(icon("Alert02Icon", 15., t.c("tone-red")))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-ink"))
                            .child(err.message.clone()),
                    ),
            );
        }

        if let Some(write_err) = &review.write_error {
            root = root.child(
                row()
                    .justify_between()
                    .gap(px(8.))
                    .p(px(10.))
                    .rounded(px(9.))
                    .bg(t.c("tone-amber-fill"))
                    .border_1()
                    .border_color(t.c("tone-amber-edge"))
                    .child(
                        row()
                            .flex_1()
                            .gap(px(8.))
                            .child(icon("Alert02Icon", 14., t.c("tone-amber")))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(12.))
                                    .text_color(t.c("shell-ink"))
                                    .child(write_err.clone()),
                            ),
                    )
                    .child(
                        button_base(
                            "pub-rev-dismiss-write-err",
                            t.tr("Dismiss", "关闭"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(r) = this.live_market.publish.review.as_mut() {
                                r.write_error = None;
                                cx.notify();
                            }
                        })),
                    ),
            );
        }

        // Case A: Convertible Claude Code / Codex plugin
        if let Some(from_harness) = &flow.convertible {
            let flow_id_conv = flow.flow_id.clone();
            root = root.child(
                card_surface(t)
                    .p(px(18.))
                    .gap(px(10.))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(icon("PlugSocketIcon", 18., t.c("shell-ink")))
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("shell-ink"))
                                    .child(if t.zh {
                                        format!("检测到 {from_harness} 插件，需转换为 Kettu 插件")
                                    } else {
                                        format!(
                                            "Detected {from_harness} plugin — convert to Kettu plugin"
                                        )
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Conversion copies skills, commands, roles, and MCP servers into a new Kettu plugin folder without changing the original files.",
                                "转换会将技能、命令、角色与 MCP 服务复制到新的 Kettu 插件目录中，不会修改原文件。",
                            )),
                    )
                    .child(
                        row().child(
                            button_base(
                                "pub-rev-convert-btn",
                                t.tr("Convert to Kettu plugin", "转换为 Kettu 插件"),
                                Some("PlugSocketIcon"),
                                BtnVariant::Primary,
                                BtnSize::Md,
                                t,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.request_publish_convert_flow(flow_id_conv.clone(), cx);
                            })),
                        ),
                    ),
            );
            return root.into_any_element();
        }

        // Case B: Multi-package candidate picker (local multi-folder or staged .zip)
        if flow.ask.is_none() && !flow.candidates.is_empty() {
            let mut list = card_surface(t).overflow_hidden();
            for (idx, cand) in flow.candidates.iter().enumerate() {
                let fid = flow.flow_id.clone();
                let subpath = cand.subpath.clone();
                list = list.child(
                    row()
                        .justify_between()
                        .gap(px(12.))
                        .px(px(14.))
                        .py(px(10.))
                        .when(idx > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .child(
                            col()
                                .min_w_0()
                                .gap(px(2.))
                                .child(
                                    row()
                                        .gap(px(8.))
                                        .child(
                                            div()
                                                .text_size(px(13.))
                                                .font_weight(ui_medium(t))
                                                .text_color(t.c("shell-ink"))
                                                .child(cand.name.clone()),
                                        )
                                        .child(status_pill(
                                            t,
                                            kind_label(&cand.kind, t),
                                            PillTone::Neutral,
                                        )),
                                )
                                .child(
                                    div()
                                        .font_family("JetBrains Mono")
                                        .text_size(px(11.5))
                                        .text_color(t.c("shell-faint"))
                                        .child({
                                            let mut bits = vec![cand.subpath.clone()];
                                            if let Some(ver) = &cand.version {
                                                bits.push(format!("v{ver}"));
                                            }
                                            if let Some(desc) = &cand.description
                                                && !desc.is_empty()
                                            {
                                                bits.push(desc.clone());
                                            }
                                            bits.join(" · ")
                                        }),
                                ),
                        )
                        .child(
                            button_base(
                                SharedString::from(format!("pub-pick-cand-{idx}")),
                                t.tr("Select", "选择"),
                                None,
                                BtnVariant::Primary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.request_publish_pick_candidate(
                                        fid.clone(),
                                        subpath.clone(),
                                        cx,
                                    );
                                },
                            )),
                        ),
                );
            }
            root = root.child(
                col()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("shell-ink"))
                            .child(t.tr("Choose a package to publish", "选择要发布的子扩展包")),
                    )
                    .child(list),
            );
            return root.into_any_element();
        }

        // Case C: Nothing publishable
        let Some(ask) = &flow.ask else {
            let mut card = card_surface(t).p(px(18.)).gap(px(8.)).child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("shell-ink"))
                    .child(t.tr("Nothing publishable found", "未发现可发布内容")),
            );
            for prob in &flow.problems {
                card = card.child(div().text_size(px(12.5)).text_color(t.c("tone-red")).child(
                    match &prob.path {
                        Some(p) => format!("{p}: {}", prob.message),
                        None => prob.message.clone(),
                    },
                ));
            }
            return root.child(card).into_any_element();
        };

        // Conversion summary banner if converted
        if let Some(conv) = review.conversion_banner.as_ref().or(ask.converted.as_ref()) {
            root = root.child(render_conversion_card(conv, t));
        }

        let main_col = if review.mode == ReviewMode::Preview {
            let preview_data = ReviewPreviewData {
                cur_name: &cur_name,
                cur_desc: &cur_desc,
                cur_about: &cur_about,
                cur_examples: &cur_examples,
                cur_homepage: &cur_homepage,
                cur_license: &cur_license,
                visibility: &review.visibility,
            };
            self.render_review_preview_column(ask, &preview_data)
        } else {
            let edit_inputs = ReviewEditInputs {
                orig_lang: &orig_lang,
                is_first,
                name_in: &name_in,
                desc_in: &desc_in,
                about_in: &about_in,
                notes_in: &notes_in,
                examples_in: &examples_in,
                homepage_in: &homepage_in,
                license_in: &license_in,
                cur_name: &cur_name,
                cur_desc: &cur_desc,
                cur_about: &cur_about,
                cur_notes: cur_notes.as_ref(),
                cur_examples: &cur_examples,
                cur_homepage: &cur_homepage,
                cur_license: &cur_license,
                name_ok,
                desc_ok,
            };
            self.render_review_edit_column(
                &review,
                ask,
                existing_listing.as_ref(),
                &edit_inputs,
                cx,
            )
        };

        let side_col = self.render_review_checks_sidebar(flow, ask, narrow);

        let columns = if narrow {
            col().w_full().gap(px(16.)).child(main_col).child(side_col)
        } else {
            row()
                .w_full()
                .items_start()
                .gap(px(16.))
                .child(main_col)
                .child(side_col)
        };

        root.child(columns).into_any_element()
    }

    fn render_review_edit_column(
        &self,
        review: &ReviewState,
        ask: &WirePublishAsk,
        existing_listing: Option<&WireMineListing>,
        inputs: &ReviewEditInputs<'_>,
        cx: &mut Context<Self>,
    ) -> Div {
        let orig_lang = inputs.orig_lang;
        let is_first = inputs.is_first;
        let name_in = inputs.name_in;
        let desc_in = inputs.desc_in;
        let about_in = inputs.about_in;
        let notes_in = inputs.notes_in;
        let examples_in = inputs.examples_in;
        let homepage_in = inputs.homepage_in;
        let license_in = inputs.license_in;
        let cur_name = inputs.cur_name;
        let cur_desc = inputs.cur_desc;
        let cur_about = inputs.cur_about;
        let cur_notes = inputs.cur_notes;
        let cur_examples = inputs.cur_examples;
        let cur_homepage = inputs.cur_homepage;
        let cur_license = inputs.cur_license;
        let name_ok = inputs.name_ok;
        let desc_ok = inputs.desc_ok;
        let t = self.theme;
        let files_open = review.files_open;
        let active_lang = review.active_language.clone();
        let is_orig_lang = active_lang.eq_ignore_ascii_case(orig_lang);
        let ai_busy = review.ai_writing.is_some();
        let uploading_shot = self.live_market.publish.is_uploading_screenshot();
        let mut col_el = col().flex_1().min_w_0().gap(px(14.));

        // Release notes (for new versions of an existing listing)
        if !is_first {
            let ver_text = match (&ask.previous, &ask.version) {
                (Some(prev), Some(next)) => format!("v{prev} → v{next}"),
                (None, Some(next)) => format!("v{next}"),
                _ => String::new(),
            };
            col_el = col_el.child(
                card_surface(t)
                    .p(px(14.))
                    .gap(px(8.))
                    .child(
                        row()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("shell-ink"))
                                    .child(t.tr("Release notes", "版本更新说明")),
                            )
                            .child(
                                row()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(t.c("shell-faint"))
                                            .child(format!(
                                                "{} / {LISTING_NOTES_MAX}",
                                                line_chars(cur_notes)
                                            )),
                                    )
                                    .when(!ver_text.is_empty(), |el| {
                                        el.child(status_pill(t, ver_text, PillTone::Info))
                                    }),
                            ),
                    )
                    .child(kettu_textarea(notes_in, 96., false, t)),
            );
        }

        // Multilingual listing text + AI README + live language save/confirm
        let mut langs: Vec<String> = ask.available_languages.clone();
        if langs.is_empty() {
            langs.push(orig_lang.to_owned());
        }
        for code in ["en", "zh-CN"] {
            if !langs.iter().any(|l| l.eq_ignore_ascii_case(code)) {
                langs.push(code.to_owned());
            }
        }
        if let Some(listing) = existing_listing {
            for code in listing.locales.keys() {
                if !langs.iter().any(|l| l.eq_ignore_ascii_case(code)) {
                    langs.push(code.clone());
                }
            }
        }

        let mut lang_bar = row().gap(px(6.)).flex_wrap();
        for (idx, code) in langs.iter().enumerate() {
            let selected = code.eq_ignore_ascii_case(&active_lang);
            let is_orig = code.eq_ignore_ascii_case(orig_lang);
            let locale_meta = existing_listing
                .and_then(|l| l.locales.get(code))
                .or_else(|| ask.locales.get(code));
            let suffix = if is_orig {
                t.tr("Original", "原语言")
            } else if locale_meta
                .is_some_and(|m| m.origin.as_deref() == Some("machine") && !m.reviewed)
            {
                t.tr("Machine", "机翻")
            } else if review
                .locale_edits
                .get(code)
                .is_some_and(|(n, d)| !n.trim().is_empty() && !d.trim().is_empty())
                || locale_meta.is_some_and(|m| m.name.is_some() || m.description.is_some())
            {
                t.tr("Author", "作者")
            } else {
                t.tr("Auto", "自动")
            };
            let code_click = code.clone();
            lang_bar = lang_bar.child(
                button_base(
                    SharedString::from(format!("pub-rev-lang-{idx}")),
                    format!("{} ({suffix})", language_label(code, t)),
                    if is_orig { Some("Globe02Icon") } else { None },
                    if selected {
                        BtnVariant::Secondary
                    } else {
                        BtnVariant::Ghost
                    },
                    BtnSize::Xs,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.switch_review_language(code_click.clone(), window, cx);
                })),
            );
        }

        let active_locale_meta = existing_listing
            .and_then(|l| l.locales.get(&active_lang))
            .or_else(|| ask.locales.get(&active_lang));
        let is_unconfirmed_machine = !is_orig_lang
            && active_locale_meta
                .is_some_and(|m| m.origin.as_deref() == Some("machine") && !m.reviewed);
        let desc_len = line_chars(cur_desc.trim());
        let active_name_valid = valid_one_line(cur_name, None, LISTING_NAME_MAX);
        let active_desc_valid = valid_one_line(cur_desc, None, LISTING_LINE_MAX);
        let flow_id_readme = review.flow.flow_id.clone();
        let readme_lang = if active_lang == "und" {
            if t.zh {
                "zh-CN".to_owned()
            } else {
                "en".to_owned()
            }
        } else {
            active_lang.clone()
        };
        let ai_readme_name = if cur_name.trim().is_empty() {
            ask.name.clone()
        } else {
            cur_name.trim().to_owned()
        };
        let ai_readme_desc = if cur_desc.trim().is_empty() {
            ask.description.clone()
        } else {
            cur_desc.trim().to_owned()
        };

        let mut text_card = card_surface(t)
            .p(px(14.))
            .gap(px(10.))
            .child(
                row()
                    .justify_between()
                    .gap(px(8.))
                    .flex_wrap()
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("shell-ink"))
                            .child(t.tr("Listing text & languages", "上架文案与多语言")),
                    )
                    .when_some(existing_listing.map(|l| l.id.clone()), |el, lid| {
                        let lid_confirm = lid.clone();
                        let lang_save = active_lang.clone();
                        let lang_confirm = active_lang.clone();
                        let save_name = cur_name.trim().to_owned();
                        let save_desc = cur_desc.trim().to_owned();
                        let can_save_text = active_name_valid && active_desc_valid;
                        el.child(
                            row()
                                .gap(px(6.))
                                .when(is_unconfirmed_machine, |r| {
                                    r.child(
                                        button_base(
                                            "pub-rev-confirm-translation",
                                            t.tr("Confirm translation", "确认机翻文案"),
                                            Some("Tick02Icon"),
                                            BtnVariant::Secondary,
                                            BtnSize::Xs,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.request_publish_write_listing_text(
                                                    WriteListingTextArgs {
                                                        listing_id: lid_confirm.clone(),
                                                        locale: lang_confirm.clone(),
                                                        name: None,
                                                        description: None,
                                                        readme: None,
                                                        confirm: true,
                                                    },
                                                    cx,
                                                );
                                            }),
                                        ),
                                    )
                                })
                                .child(
                                    button_base(
                                        "pub-rev-save-lang-text",
                                        t.tr("Save text", "保存此语言"),
                                        None,
                                        if can_save_text {
                                            BtnVariant::Secondary
                                        } else {
                                            BtnVariant::Ghost
                                        },
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .when(
                                        can_save_text,
                                        |btn| {
                                            btn.on_click(cx.listener(move |this, _, _, cx| {
                                                if is_orig_lang {
                                                    this.request_publish_update_listing(
                                                        lid.clone(),
                                                        json!({
                                                            "action": "publish.updateListing",
                                                            "listingId": lid,
                                                            "name": save_name,
                                                            "description": save_desc,
                                                        }),
                                                        false,
                                                        false,
                                                        cx,
                                                    );
                                                } else {
                                                    this.request_publish_write_listing_text(
                                                        WriteListingTextArgs {
                                                            listing_id: lid.clone(),
                                                            locale: lang_save.clone(),
                                                            name: Some(save_name.clone()),
                                                            description: Some(save_desc.clone()),
                                                            readme: None,
                                                            confirm: false,
                                                        },
                                                        cx,
                                                    );
                                                }
                                            }))
                                        },
                                    ),
                                ),
                        )
                    }),
            )
            .child(lang_bar)
            .child(
                col()
                    .gap(px(4.))
                    .child(
                        row()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(ui_medium(t))
                                    .text_color(t.c("shell-ink"))
                                    .child(t.tr("Name", "名称")),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(if is_orig_lang && !name_ok {
                                        t.c("tone-red")
                                    } else {
                                        t.c("shell-faint")
                                    })
                                    .child(format!(
                                        "{} / {LISTING_NAME_MAX}",
                                        line_chars(cur_name.trim())
                                    )),
                            ),
                    )
                    .child(kettu_input(name_in, None, false, 34., t)),
            )
            .child(
                col()
                    .gap(px(4.))
                    .child(
                        row()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(ui_medium(t))
                                    .text_color(t.c("shell-ink"))
                                    .child(t.tr("One-line description", "一句话简介")),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(if is_orig_lang && !desc_ok {
                                        t.c("tone-red")
                                    } else {
                                        t.c("shell-faint")
                                    })
                                    .child(format!("{desc_len} / {LISTING_LINE_MAX}")),
                            ),
                    )
                    .child(kettu_input(desc_in, None, false, 34., t)),
            );

        // Unadopted AI README draft banner (matches upstream: never overwrites until adopted)
        if let Some(draft_readme) = review.readme_drafts.get(&active_lang).cloned() {
            let adopt_text = draft_readme.clone();
            let edit_text = draft_readme.clone();
            let regen_flow = flow_id_readme.clone();
            let regen_name = ai_readme_name.clone();
            let regen_desc = ai_readme_desc.clone();
            let regen_lang = readme_lang.clone();
            let lang_adopt = active_lang.clone();
            let lang_edit = active_lang.clone();
            let live_id_adopt = existing_listing.map(|l| l.id.clone());

            text_card = text_card.child(
                col()
                    .gap(px(8.))
                    .p(px(12.))
                    .rounded(px(9.))
                    .bg(t.c("info-tint"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .child(
                        row()
                            .justify_between()
                            .gap(px(8.))
                            .flex_wrap()
                            .child(
                                row()
                                    .gap(px(6.))
                                    .child(icon("AiMagicIcon", 14., t.c("control-on")))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(ui_medium(t))
                                            .text_color(t.c("shell-ink"))
                                            .child(t.tr(
                                                "AI README draft (not adopted yet)",
                                                "AI 生成的说明草稿（尚未采纳）",
                                            )),
                                    ),
                            )
                            .child(
                                row()
                                    .gap(px(6.))
                                    .child(
                                        button_base(
                                            "pub-rev-ai-readme-again",
                                            t.tr("Regenerate", "重新生成"),
                                            None,
                                            BtnVariant::Ghost,
                                            BtnSize::Xs,
                                            t,
                                        )
                                        .when(
                                            !ai_busy,
                                            |btn| {
                                                btn.on_click(cx.listener(move |this, _, _, cx| {
                                                    this.request_publish_write_readme(
                                                        regen_flow.clone(),
                                                        regen_name.clone(),
                                                        regen_desc.clone(),
                                                        regen_lang.clone(),
                                                        cx,
                                                    );
                                                }))
                                            },
                                        ),
                                    )
                                    .child(
                                        button_base(
                                            "pub-rev-ai-readme-edit",
                                            t.tr("Edit", "填入编辑"),
                                            None,
                                            BtnVariant::Secondary,
                                            BtnSize::Xs,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, window, cx| {
                                                let a = this.publish_about_input(window, cx);
                                                a.update(cx, |s, cx| {
                                                    s.set_value(edit_text.clone(), window, cx)
                                                });
                                                if let Some(r) =
                                                    this.live_market.publish.review.as_mut()
                                                {
                                                    r.readme_edits.insert(
                                                        lang_edit.clone(),
                                                        edit_text.clone(),
                                                    );
                                                    r.readme_drafts.remove(&lang_edit);
                                                }
                                                cx.notify();
                                            }),
                                        ),
                                    )
                                    .child(
                                        button_base(
                                            "pub-rev-ai-readme-adopt",
                                            t.tr("Adopt", "采纳"),
                                            Some("Tick02Icon"),
                                            BtnVariant::Primary,
                                            BtnSize::Xs,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, window, cx| {
                                                let a = this.publish_about_input(window, cx);
                                                a.update(cx, |s, cx| {
                                                    s.set_value(adopt_text.clone(), window, cx)
                                                });
                                                if let Some(r) =
                                                    this.live_market.publish.review.as_mut()
                                                {
                                                    r.readme_edits.insert(
                                                        lang_adopt.clone(),
                                                        adopt_text.clone(),
                                                    );
                                                    r.readme_drafts.remove(&lang_adopt);
                                                }
                                                if let Some(lid) = live_id_adopt.clone() {
                                                    if is_orig_lang {
                                                        this.request_publish_update_listing(
                                                            lid.clone(),
                                                            json!({
                                                                "action": "publish.updateListing",
                                                                "listingId": lid,
                                                                "about": adopt_text,
                                                            }),
                                                            false,
                                                            false,
                                                            cx,
                                                        );
                                                    } else {
                                                        this.request_publish_write_listing_text(
                                                            WriteListingTextArgs {
                                                                listing_id: lid,
                                                                locale: lang_adopt.clone(),
                                                                name: None,
                                                                description: None,
                                                                readme: Some(Some(
                                                                    adopt_text.clone(),
                                                                )),
                                                                confirm: false,
                                                            },
                                                            cx,
                                                        );
                                                    }
                                                }
                                                cx.notify();
                                            }),
                                        ),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("shell-row"))
                            .child(draft_readme),
                    ),
            );
        }

        let live_id_readme = existing_listing.map(|l| l.id.clone());
        let lang_readme_save = active_lang.clone();
        let cur_about_save = cur_about.trim().to_owned();
        text_card = text_card.child(
            col()
                .gap(px(6.))
                .child(
                    row()
                        .justify_between()
                        .gap(px(8.))
                        .flex_wrap()
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(ui_medium(t))
                                .text_color(t.c("shell-ink"))
                                .child(
                                    t.tr("README / About (optional)", "详细介绍 / README（可选）"),
                                ),
                        )
                        .child(
                            row()
                                .gap(px(6.))
                                .child(
                                    button_base(
                                        "pub-rev-ai-readme",
                                        if review.ai_writing.as_deref() == Some("readme") {
                                            t.tr("Writing…", "生成中…")
                                        } else {
                                            t.tr("Write with AI", "AI 撰写 README")
                                        },
                                        Some("AiMagicIcon"),
                                        BtnVariant::Secondary,
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .when(!ai_busy, |btn| {
                                        btn.on_click(cx.listener(move |this, _, _, cx| {
                                            this.request_publish_write_readme(
                                                flow_id_readme.clone(),
                                                ai_readme_name.clone(),
                                                ai_readme_desc.clone(),
                                                readme_lang.clone(),
                                                cx,
                                            );
                                        }))
                                    }),
                                )
                                .when_some(live_id_readme, |r, lid| {
                                    r.child(
                                        button_base(
                                            "pub-rev-save-readme",
                                            t.tr("Save README", "保存 README"),
                                            None,
                                            BtnVariant::Ghost,
                                            BtnSize::Xs,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                if is_orig_lang {
                                                    this.request_publish_update_listing(
                                                        lid.clone(),
                                                        json!({
                                                            "action": "publish.updateListing",
                                                            "listingId": lid,
                                                            "about": cur_about_save,
                                                        }),
                                                        false,
                                                        false,
                                                        cx,
                                                    );
                                                } else {
                                                    let val = if cur_about_save.is_empty() {
                                                        None
                                                    } else {
                                                        Some(cur_about_save.clone())
                                                    };
                                                    this.request_publish_write_listing_text(
                                                        WriteListingTextArgs {
                                                            listing_id: lid.clone(),
                                                            locale: lang_readme_save.clone(),
                                                            name: None,
                                                            description: None,
                                                            readme: Some(val),
                                                            confirm: false,
                                                        },
                                                        cx,
                                                    );
                                                }
                                            }),
                                        ),
                                    )
                                })
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(t.c("shell-faint"))
                                        .child(format!(
                                            "{} / {LISTING_ABOUT_MAX}",
                                            line_chars(cur_about)
                                        )),
                                ),
                        ),
                )
                .child(kettu_textarea(about_in, 100., false, t)),
        );
        col_el = col_el.child(text_card);

        // Categories card + AI auto-category pick
        if ask.category_required || !review.categories.is_empty() {
            let flow_id_cat = review.flow.flow_id.clone();
            let cat_name = if cur_name.trim().is_empty() {
                ask.name.clone()
            } else {
                cur_name.trim().to_owned()
            };
            let cat_desc = if cur_desc.trim().is_empty() {
                ask.description.clone()
            } else {
                cur_desc.trim().to_owned()
            };
            let live_id_cat = existing_listing.map(|l| l.id.clone());

            let mut cat_chips = row().gap(px(6.)).flex_wrap();
            for slug in PUBLISH_CATEGORIES {
                let selected = review.categories.iter().any(|c| c == slug);
                let slug_owned = slug.to_owned();
                let lid_opt = live_id_cat.clone();
                cat_chips = cat_chips.child(
                    button_base(
                        SharedString::from(format!("pub-rev-cat-{slug}")),
                        category_label(slug, t),
                        if selected { Some("Tick02Icon") } else { None },
                        if selected {
                            BtnVariant::Primary
                        } else {
                            BtnVariant::Secondary
                        },
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let next_cats = {
                            let Some(r) = this.live_market.publish.review.as_mut() else {
                                return;
                            };
                            if let Some(pos) = r.categories.iter().position(|c| c == &slug_owned) {
                                r.categories.remove(pos);
                            } else if r.categories.len() < LISTING_CATEGORIES_MAX {
                                r.categories.push(slug_owned.clone());
                            } else {
                                r.categories.remove(0);
                                r.categories.push(slug_owned.clone());
                            }
                            r.categories.clone()
                        };
                        if let Some(lid) = lid_opt.clone() {
                            this.request_publish_update_listing(
                                lid.clone(),
                                json!({
                                    "action": "publish.updateListing",
                                    "listingId": lid,
                                    "categories": next_cats,
                                }),
                                false,
                                false,
                                cx,
                            );
                        }
                        cx.notify();
                    })),
                );
            }

            col_el = col_el.child(
                card_surface(t)
                    .p(px(14.))
                    .gap(px(8.))
                    .child(
                        row()
                            .justify_between()
                            .gap(px(8.))
                            .flex_wrap()
                            .child(
                                row()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.c("shell-ink"))
                                            .child(
                                                t.tr("Categories (up to 2)", "分类（最多 2 个）"),
                                            ),
                                    )
                                    .when(
                                        is_first
                                            && ask.category_required
                                            && review.categories.is_empty(),
                                        |el| {
                                            el.child(status_pill(
                                                t,
                                                t.tr("Required", "必选"),
                                                PillTone::Warn,
                                            ))
                                        },
                                    ),
                            )
                            .child(
                                button_base(
                                    "pub-rev-ai-category",
                                    if review.ai_writing.as_deref() == Some("category") {
                                        t.tr("Picking…", "识别中…")
                                    } else {
                                        t.tr("Auto-pick category", "AI 自动分类")
                                    },
                                    Some("AiMagicIcon"),
                                    BtnVariant::Secondary,
                                    BtnSize::Xs,
                                    t,
                                )
                                .when(!ai_busy, |btn| {
                                    btn.on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(r) = this.live_market.publish.review.as_mut() {
                                            r.categories.clear();
                                        }
                                        this.request_publish_write_category(
                                            flow_id_cat.clone(),
                                            cat_name.clone(),
                                            cat_desc.clone(),
                                            cx,
                                        );
                                    }))
                                }),
                            ),
                    )
                    .child(cat_chips),
            );
        }

        // Examples block (upstream ExamplesBlock: up to 6 one-line prompts)
        let examples_over = cur_examples.len() > LISTING_EXAMPLES_MAX;
        let examples_to_save = cur_examples.to_vec();
        col_el = col_el.child(
            card_surface(t)
                .p(px(14.))
                .gap(px(8.))
                .child(
                    row()
                        .justify_between()
                        .gap(px(8.))
                        .flex_wrap()
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("shell-ink"))
                                .child(t.tr("Try asking (examples)", "示例提问（可选）")),
                        )
                        .child(
                            row()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(if examples_over {
                                            t.c("tone-red")
                                        } else {
                                            t.c("shell-faint")
                                        })
                                        .child(format!(
                                            "{} / {LISTING_EXAMPLES_MAX}",
                                            cur_examples.len()
                                        )),
                                )
                                .when_some(existing_listing.map(|l| l.id.clone()), |el, lid| {
                                    let save_list = examples_to_save.clone();
                                    el.child(
                                        button_base(
                                            "pub-rev-save-examples",
                                            t.tr("Save examples", "保存示例"),
                                            None,
                                            if examples_over {
                                                BtnVariant::Ghost
                                            } else {
                                                BtnVariant::Secondary
                                            },
                                            BtnSize::Xs,
                                            t,
                                        )
                                        .when(!examples_over, |btn| {
                                            btn.on_click(cx.listener(move |this, _, _, cx| {
                                                this.request_publish_update_listing(
                                                    lid.clone(),
                                                    json!({
                                                        "action": "publish.updateListing",
                                                        "listingId": lid,
                                                        "examples": save_list,
                                                    }),
                                                    false,
                                                    false,
                                                    cx,
                                                );
                                            }))
                                        }),
                                    )
                                }),
                        ),
                )
                .child(kettu_textarea(examples_in, 84., false, t))
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(if examples_over {
                            t.c("tone-red")
                        } else {
                            t.c("shell-faint")
                        })
                        .child(if examples_over {
                            t.tr(
                                "At most 6 example requests (one per line).",
                                "最多填写 6 条示例提问（每行一条）。",
                            )
                        } else {
                            t.tr(
                                "One example request per line; shown as suggestion chips on the listing page.",
                                "每行一条示例提问，将在市场详情页展示为可点击提示。",
                            )
                        }),
                ),
        );

        // Links block (upstream LinksBlock: License SPDX & Homepage HTTPS URL)
        let license_valid = valid_license_id(cur_license);
        let homepage_valid = valid_https_url(cur_homepage);
        let links_valid = license_valid && homepage_valid;
        let save_license = cur_license.to_owned();
        let save_homepage = cur_homepage.to_owned();
        col_el = col_el.child(
            card_surface(t)
                .p(px(14.))
                .gap(px(10.))
                .child(
                    row()
                        .justify_between()
                        .gap(px(8.))
                        .flex_wrap()
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("shell-ink"))
                                .child(t.tr("License & homepage", "许可证与主页")),
                        )
                        .when_some(existing_listing.map(|l| l.id.clone()), |el, lid| {
                            let lic_val = save_license.clone();
                            let hp_val = save_homepage.clone();
                            el.child(
                                button_base(
                                    "pub-rev-save-links",
                                    t.tr("Save links", "保存链接"),
                                    None,
                                    if links_valid {
                                        BtnVariant::Secondary
                                    } else {
                                        BtnVariant::Ghost
                                    },
                                    BtnSize::Xs,
                                    t,
                                )
                                .when(links_valid, |btn| {
                                    btn.on_click(cx.listener(move |this, _, _, cx| {
                                        let lic_json = if lic_val.is_empty() {
                                            serde_json::Value::Null
                                        } else {
                                            json!(lic_val)
                                        };
                                        let hp_json = if hp_val.is_empty() {
                                            serde_json::Value::Null
                                        } else {
                                            json!(hp_val)
                                        };
                                        this.request_publish_update_listing(
                                            lid.clone(),
                                            json!({
                                                "action": "publish.updateListing",
                                                "listingId": lid,
                                                "license": lic_json,
                                                "homepage": hp_json,
                                            }),
                                            false,
                                            false,
                                            cx,
                                        );
                                    }))
                                }),
                            )
                        }),
                )
                .child(
                    col()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(ui_medium(t))
                                .text_color(t.c("shell-ink"))
                                .child(t.tr("License (SPDX, e.g. MIT or Apache-2.0)", "许可证（SPDX，如 MIT 或 Apache-2.0）")),
                        )
                        .child(kettu_input(license_in, None, false, 34., t))
                        .when(!license_valid, |el| {
                            el.child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(t.c("tone-red"))
                                    .child(t.tr(
                                        "Use a valid SPDX identifier (e.g. MIT, Apache-2.0, MIT OR Apache-2.0).",
                                        "请输入有效的 SPDX 许可证标识（如 MIT、Apache-2.0）。",
                                    )),
                            )
                        }),
                )
                .child(
                    col()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(ui_medium(t))
                                .text_color(t.c("shell-ink"))
                                .child(t.tr("Homepage (HTTPS URL)", "项目主页（HTTPS 链接）")),
                        )
                        .child(kettu_input(homepage_in, Some("Link01Icon"), false, 34., t))
                        .when(!homepage_valid, |el| {
                            el.child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(t.c("tone-red"))
                                    .child(t.tr(
                                        "Homepage must start with https:// and contain no spaces.",
                                        "主页链接必须以 https:// 开头且不含空格。",
                                    )),
                            )
                        }),
                ),
        );

        // Screenshots block (live upload/remove for existing listings, folder paths for first publish)
        if let Some(listing) = existing_listing {
            let lid_upload = listing.id.clone();
            let shots = listing.screenshots.clone();
            let mut shot_grid = row().gap(px(8.)).flex_wrap();
            for (idx, shot) in shots.iter().enumerate() {
                let lid_rem = listing.id.clone();
                let remaining: Vec<String> = shots
                    .iter()
                    .filter(|s| s.sha256 != shot.sha256)
                    .map(|s| s.sha256.clone())
                    .collect();
                let decoded = self
                    .live_market
                    .publish
                    .screenshot_images
                    .get(&shot.sha256)
                    .and_then(|opt| opt.clone());
                let thumb = if let Some(image) = decoded {
                    div()
                        .w(px(120.))
                        .h(px(76.))
                        .rounded(px(7.))
                        .overflow_hidden()
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .child(img(image).w_full().h_full().object_fit(ObjectFit::Cover))
                } else {
                    row()
                        .w(px(120.))
                        .h(px(76.))
                        .rounded(px(7.))
                        .justify_center()
                        .bg(t.c("bg-subtle"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .child(icon("ImageUploadIcon", 16., t.c("shell-faint")))
                };
                shot_grid = shot_grid.child(
                    col().gap(px(4.)).child(thumb).child(
                        button_base(
                            SharedString::from(format!("pub-rev-rm-shot-{idx}")),
                            t.tr("Remove", "移除"),
                            Some("Cancel01Icon"),
                            BtnVariant::Ghost,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_publish_remove_screenshot(
                                lid_rem.clone(),
                                remaining.clone(),
                                cx,
                            );
                        })),
                    ),
                );
            }
            col_el = col_el.child(
                card_surface(t)
                    .p(px(14.))
                    .gap(px(8.))
                    .child(
                        row()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("shell-ink"))
                                    .child(if t.zh {
                                        format!(
                                            "截图（{} / {LISTING_SCREENSHOTS_MAX}）",
                                            shots.len()
                                        )
                                    } else {
                                        format!(
                                            "Screenshots ({} / {LISTING_SCREENSHOTS_MAX})",
                                            shots.len()
                                        )
                                    }),
                            )
                            .when(shots.len() < LISTING_SCREENSHOTS_MAX, |el| {
                                el.child(
                                    button_base(
                                        "pub-rev-upload-shot",
                                        if uploading_shot {
                                            t.tr("Uploading…", "上传中…")
                                        } else {
                                            t.tr("Add screenshot", "上传截图")
                                        },
                                        Some("ImageUploadIcon"),
                                        BtnVariant::Secondary,
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .when(
                                        !uploading_shot,
                                        |btn| {
                                            btn.on_click(cx.listener(move |this, _, _, cx| {
                                                this.pick_screenshot_for_listing(
                                                    lid_upload.clone(),
                                                    cx,
                                                );
                                            }))
                                        },
                                    ),
                                )
                            }),
                    )
                    .when(!shots.is_empty(), |el| el.child(shot_grid))
                    .when(shots.is_empty(), |el| {
                        el.child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-faint"))
                                .child(t.tr(
                                    "Add PNG, JPEG, or WebP screenshots (up to 2 MB each).",
                                    "支持上传 PNG、JPEG 或 WebP 截图（单张不超过 2 MB）。",
                                )),
                        )
                    }),
            );
        } else if !ask.folder_screenshots.is_empty() {
            let mut list = row().gap(px(6.)).flex_wrap();
            for path in &ask.folder_screenshots {
                list = list.child(status_pill(t, path.clone(), PillTone::Neutral));
            }
            col_el = col_el.child(
                card_surface(t)
                    .p(px(14.))
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("shell-ink"))
                            .child(t.tr("Screenshots from folder", "目录中的截图")),
                    )
                    .child(list),
            );
        }

        // What an install adds & plugin permissions
        if !ask.adds.is_empty() || !ask.plugin_permissions.is_empty() {
            let mut adds_card = card_surface(t).p(px(14.)).gap(px(8.)).child(
                div()
                    .text_size(px(13.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("shell-ink"))
                    .child(t.tr("What installs will add", "安装后将添加的内容")),
            );
            for group in &ask.adds {
                adds_card = adds_card.child(
                    row()
                        .gap(px(8.))
                        .flex_wrap()
                        .child(status_pill(t, group.label.clone(), PillTone::Neutral))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-muted"))
                                .child(group.items.join(", ")),
                        ),
                );
            }
            if !ask.plugin_permissions.is_empty() {
                adds_card = adds_card.child(
                    col()
                        .gap(px(4.))
                        .pt(px(4.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(ui_medium(t))
                                .text_color(t.c("shell-ink"))
                                .child(t.tr("Declared script permissions", "声明的脚本权限")),
                        )
                        .child(
                            div()
                                .font_family("JetBrains Mono")
                                .text_size(px(11.5))
                                .text_color(t.c("shell-muted"))
                                .child(ask.plugin_permissions.join(", ")),
                        ),
                );
            }
            if !ask.plugin_notes.is_empty() {
                let mut notes_col = col().gap(px(3.));
                for note in &ask.plugin_notes {
                    notes_col = notes_col.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("shell-faint"))
                            .child(note.clone()),
                    );
                }
                adds_card = adds_card.child(notes_col);
            }
            col_el = col_el.child(adds_card);
        }

        // Theme check grid
        if let Some(theme) = &ask.theme {
            col_el = col_el.child(
                card_surface(t)
                    .p(px(14.))
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("shell-ink"))
                            .child(t.tr("Theme verification", "主题包预检")),
                    )
                    .child(
                        row()
                            .gap(px(8.))
                            .flex_wrap()
                            .child(status_pill(
                                t,
                                format!("Format v{}", theme.format),
                                PillTone::Neutral,
                            ))
                            .child(status_pill(
                                t,
                                format!("{} {}", theme.options_count, t.tr("options", "个配置项")),
                                PillTone::Neutral,
                            ))
                            .child(status_pill(
                                t,
                                format!(
                                    "{} {} · {} {}",
                                    theme.font_count,
                                    t.tr("fonts", "字体"),
                                    theme.image_count,
                                    t.tr("images", "图片")
                                ),
                                PillTone::Info,
                            ))
                            .child(status_pill(
                                t,
                                if theme.contrast_issues == 0 {
                                    t.tr("Contrast OK", "对比度通过").to_owned()
                                } else {
                                    format!(
                                        "{} {}",
                                        theme.contrast_issues,
                                        t.tr("contrast warnings", "项对比度告警")
                                    )
                                },
                                if theme.contrast_issues == 0 {
                                    PillTone::Ok
                                } else {
                                    PillTone::Warn
                                },
                            ))
                            .when(!theme.modes.is_empty(), |el| {
                                el.child(status_pill(t, theme.modes.join(" / "), PillTone::Neutral))
                            })
                            .when(theme.has_css, |el| {
                                el.child(status_pill(t, "theme.css", PillTone::Info))
                            }),
                    ),
            );
        }

        // Diff changes (for new versions)
        if let Some(changes) = &ask.changes
            && !changes.is_empty()
        {
            let mut diff_card = card_surface(t).p(px(14.)).gap(px(6.)).child(
                div()
                    .text_size(px(13.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("shell-ink"))
                    .child(t.tr("Changes since current version", "相对当前版本的改动")),
            );
            for ch in changes.iter().take(20) {
                let badge = match ch.kind.as_str() {
                    "added" => status_pill(t, "+", PillTone::Ok),
                    "removed" => status_pill(t, "-", PillTone::Bad),
                    _ => status_pill(t, format!("+{} -{}", ch.added, ch.removed), PillTone::Info),
                };
                diff_card = diff_card.child(
                    row()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .font_family("JetBrains Mono")
                                .text_size(px(11.5))
                                .text_color(t.c("shell-row"))
                                .truncate()
                                .child(ch.path.clone()),
                        )
                        .child(badge),
                );
            }
            col_el = col_el.child(diff_card);
        }

        // Files disclosure
        let mut files_card = card_surface(t).p(px(14.)).gap(px(8.)).child(
            row()
                .justify_between()
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("shell-ink"))
                        .child(if t.zh {
                            format!(
                                "将上传的文件（{} · {}）",
                                ask.files.len(),
                                format_bytes(ask.bytes)
                            )
                        } else {
                            format!(
                                "Files to upload ({} · {})",
                                ask.files.len(),
                                format_bytes(ask.bytes)
                            )
                        }),
                )
                .child(
                    button_base(
                        "pub-rev-toggle-files",
                        if files_open {
                            t.tr("Hide", "收起")
                        } else {
                            t.tr("Show", "展开")
                        },
                        None,
                        BtnVariant::Ghost,
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(r) = this.live_market.publish.review.as_mut() {
                            r.files_open = !r.files_open;
                            cx.notify();
                        }
                    })),
                ),
        );
        if files_open {
            let mut list = col().gap(px(3.));
            for file in ask.files.iter().take(60) {
                list = list.child(
                    row()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .font_family("JetBrains Mono")
                                .text_size(px(11.5))
                                .text_color(t.c("shell-row"))
                                .truncate()
                                .child(file.path.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(t.c("shell-faint"))
                                .child(format_bytes(file.size)),
                        ),
                );
            }
            files_card = files_card.child(list);
        }
        col_el.child(files_card)
    }

    fn render_review_preview_column(
        &self,
        ask: &WirePublishAsk,
        preview: &ReviewPreviewData<'_>,
    ) -> Div {
        let t = self.theme;
        let name = if preview.cur_name.trim().is_empty() {
            ask.name.clone()
        } else {
            preview.cur_name.trim().to_owned()
        };
        let desc = if preview.cur_desc.trim().is_empty() {
            ask.description.clone()
        } else {
            preview.cur_desc.trim().to_owned()
        };
        let about = if preview.cur_about.trim().is_empty() {
            ask.about.clone().unwrap_or_default()
        } else {
            preview.cur_about.trim().to_owned()
        };
        let visibility = preview.visibility;
        let handle = self
            .live_market
            .publish
            .overview
            .as_ref()
            .and_then(|o| o.publisher.as_ref())
            .map(|p| p.handle.as_str())
            .or(ask.suggested_handle.as_deref())
            .unwrap_or("you");

        let mut col_el = col()
            .flex_1()
            .min_w_0()
            .gap(px(14.))
            .child(
                card_surface(t)
                    .p(px(16.))
                    .gap(px(10.))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("shell-faint"))
                            .child(t.tr("Discover card preview", "市场卡片预览")),
                    )
                    .child(
                        row()
                            .justify_between()
                            .gap(px(12.))
                            .child(
                                col()
                                    .min_w_0()
                                    .gap(px(3.))
                                    .child(
                                        div()
                                            .text_size(px(15.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.c("shell-ink"))
                                            .child(name),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .text_color(t.c("shell-muted"))
                                            .child(desc),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(t.c("shell-faint"))
                                            .child(format!(
                                                "@{}/{} · {} · {} · v{}",
                                                handle,
                                                ask.slug,
                                                kind_label(&ask.kind, t),
                                                visibility_label(visibility, t),
                                                ask.version.as_deref().unwrap_or("1.0.0")
                                            )),
                                    ),
                            )
                            .child(status_pill(t, t.tr("Install", "安装"), PillTone::Accent)),
                    ),
            )
            .when(!about.is_empty(), |el| {
                el.child(
                    card_surface(t)
                        .p(px(16.))
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("shell-ink"))
                                .child(t.tr("About", "详细介绍")),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.c("shell-row"))
                                .child(about),
                        ),
                )
            });

        if !preview.cur_examples.is_empty() {
            let mut chips = row().gap(px(6.)).flex_wrap();
            for ex in preview.cur_examples.iter().take(LISTING_EXAMPLES_MAX) {
                chips = chips.child(status_pill(t, ex.clone(), PillTone::Neutral));
            }
            col_el = col_el.child(
                card_surface(t)
                    .p(px(16.))
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("shell-ink"))
                            .child(t.tr("Try asking", "示例提问")),
                    )
                    .child(chips),
            );
        }

        if !preview.cur_license.is_empty() || !preview.cur_homepage.is_empty() {
            let mut meta = col().gap(px(6.));
            if !preview.cur_license.is_empty() {
                meta = meta.child(
                    row()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-faint"))
                                .child(t.tr("License", "许可证")),
                        )
                        .child(
                            div()
                                .font_family("JetBrains Mono")
                                .text_size(px(12.))
                                .text_color(t.c("shell-ink"))
                                .child(preview.cur_license.to_owned()),
                        ),
                );
            }
            if !preview.cur_homepage.is_empty() {
                meta = meta.child(
                    row()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-faint"))
                                .child(t.tr("Homepage", "主页")),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-ink"))
                                .child(preview.cur_homepage.to_owned()),
                        ),
                );
            }
            col_el = col_el.child(card_surface(t).p(px(16.)).child(meta));
        }

        col_el
    }

    fn render_review_checks_sidebar(
        &self,
        flow: &WirePublishFlow,
        ask: &WirePublishAsk,
        narrow: bool,
    ) -> Div {
        let t = self.theme;
        let checks = build_check_rows(ask, &flow.problems, t);
        let mut card = card_surface(t)
            .when(narrow, |el| el.w_full())
            .when(!narrow, |el| el.w(px(290.)).flex_none())
            .p(px(14.))
            .gap(px(10.))
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("shell-ink"))
                    .child(t.tr("Pre-publish checks", "发布前检查")),
            );

        for row_item in checks {
            let (ic, color) = match row_item.tone {
                CheckTone::Ok => ("Tick02Icon", t.c("success")),
                CheckTone::Bad => ("Alert02Icon", t.c("tone-red")),
                CheckTone::Info => ("InformationCircleIcon", t.c("info")),
                CheckTone::Wait => ("Clock01Icon", t.c("shell-faint")),
            };
            let mut body = col().min_w_0().gap(px(2.)).child(
                div()
                    .text_size(px(12.5))
                    .font_weight(ui_medium(t))
                    .text_color(t.c("shell-ink"))
                    .child(row_item.title),
            );
            for line in row_item.lines.iter().take(4) {
                body = body.child(
                    div()
                        .text_size(px(11.5))
                        .when(row_item.mono, |el| el.font_family("JetBrains Mono"))
                        .text_color(if row_item.tone == CheckTone::Bad {
                            t.c("tone-red")
                        } else {
                            t.c("shell-faint")
                        })
                        .child(line.clone()),
                );
            }
            card = card.child(
                row()
                    .gap(px(8.))
                    .items_start()
                    .child(icon(ic, 14., color))
                    .child(body),
            );
        }

        card
    }
}
