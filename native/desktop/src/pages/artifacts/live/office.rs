//! GPUI views for Office file round-trip (`artifacts.officeSummary`, `artifacts.openOfficeFile`,
//! `artifacts.saveBack`, `artifacts.syncStopped`).
use gpui::{Div, FontWeight, div, prelude::*, px};
use gpui_component::input::Input;

use crate::{
    Workbench,
    artifacts_live::{
        ArtifactDetail, artifact_error_label,
        office::{OfficeFileLink, OfficeSummary},
    },
    pages::kit::{action_btn, chip_btn, pill_badge, seg_btn, seg_track, surface_card},
    ui::{col, icon, row},
};

use super::notice_banner;

fn save_back_ledger(format: &str, zh: bool) -> (Vec<&'static str>, Vec<&'static str>) {
    match (format, zh) {
        ("docx", true) => (
            vec!["Word 样式、字体和颜色", "页面版式、页眉页脚", "批注和修订"],
            vec!["标题、列表、表格、图片和脚注，按这份文档重新写出"],
        ),
        ("docx", false) => (
            vec![
                "Word styles, fonts and colors",
                "Page layout, headers and footers",
                "Word comments and tracked changes",
            ],
            vec!["Headings, lists, tables, pictures and footnotes rewritten from this document"],
        ),
        ("pptx", true) => (
            vec!["动画和切换", "母版和版式"],
            vec!["按这份幻灯片重新写出；导入时转成图片的内容仍是图片"],
        ),
        ("pptx", false) => (
            vec!["Animations and transitions", "Slide masters and layouts"],
            vec!["Rewritten from this deck; items imported as pictures stay pictures"],
        ),
        ("xlsx", true) => (
            vec![
                "图片和数据透视表",
                "数据验证、条件格式和宏",
                "Kettu 读不了的图表",
            ],
            vec!["值、公式、样式、合并、列宽、冻结、筛选和图表"],
        ),
        ("xlsx", false) => (
            vec![
                "Pictures and pivot tables",
                "Data validation, conditional formatting and macros",
                "Charts Kettu cannot read",
            ],
            vec!["Values, formulas, styles, merges, widths, freeze panes, filters and charts"],
        ),
        (_, true) => (
            vec!["其他工作表", "公式和样式"],
            vec!["第一个工作表的值（公式存成计算结果）"],
        ),
        (_, false) => (
            vec!["Other sheets", "Formulas and styles"],
            vec!["Values of the first sheet (formulas saved as results)"],
        ),
    }
}

fn format_office_summary_lines(summary: &OfficeSummary, zh: bool) -> (Vec<String>, Vec<String>) {
    let mut keeps = Vec::new();
    let mut loses = Vec::new();
    match summary {
        OfficeSummary::Docx {
            headings,
            tables,
            pictures,
            dropped_pictures,
            headers,
            comments,
            changes,
        } => {
            if zh {
                keeps.push(format!(
                    "将导入 {headings} 个标题、{tables} 张表格、{pictures} 张图片"
                ));
                if *dropped_pictures > 0 {
                    loses.push(format!("{dropped_pictures} 张不受支持格式的图片会被忽略"));
                }
                if *headers {
                    loses.push("页眉和页脚不会保留".into());
                }
                if *comments > 0 {
                    loses.push(format!("{comments} 条 Word 批注不会保留"));
                }
                if *changes {
                    loses.push("修订记录不会保留".into());
                }
            } else {
                keeps.push(format!(
                    "Brings in {headings} headings, {tables} tables, {pictures} pictures"
                ));
                if *dropped_pictures > 0 {
                    loses.push(format!("{dropped_pictures} unsupported picture(s) skipped"));
                }
                if *headers {
                    loses.push("Headers and footers are not kept".into());
                }
                if *comments > 0 {
                    loses.push(format!("{comments} Word comment(s) are not kept"));
                }
                if *changes {
                    loses.push("Tracked changes are not kept".into());
                }
            }
        }
        OfficeSummary::Pptx {
            slides,
            pictures,
            notes,
            as_pictures,
            as_tables,
            dropped,
        } => {
            if zh {
                keeps.push(format!(
                    "将导入 {slides} 张幻灯片、{pictures} 张图片、{notes} 页备注"
                ));
                if *as_pictures > 0 {
                    loses.push(format!("{as_pictures} 个元素会转为图片"));
                }
                if *as_tables > 0 {
                    loses.push(format!("{as_tables} 个图表会转为数据表"));
                }
                if *dropped > 0 {
                    loses.push(format!("{dropped} 个不支持的元素会被忽略"));
                }
            } else {
                keeps.push(format!(
                    "Brings in {slides} slides, {pictures} pictures, {notes} speaker notes"
                ));
                if *as_pictures > 0 {
                    loses.push(format!("{as_pictures} element(s) imported as pictures"));
                }
                if *as_tables > 0 {
                    loses.push(format!("{as_tables} chart(s) imported as tables"));
                }
                if *dropped > 0 {
                    loses.push(format!("{dropped} unsupported element(s) skipped"));
                }
            }
        }
        OfficeSummary::Xlsx {
            sheets,
            formulas,
            merges,
            charts,
            dropped_charts,
            dropped_pictures,
        } => {
            if zh {
                keeps.push(format!(
                    "将导入 {sheets} 个工作表、{formulas} 个公式、{merges} 处合并、{charts} 个图表"
                ));
                if *dropped_charts > 0 {
                    loses.push(format!("{dropped_charts} 个无法读取的图表会被忽略"));
                }
                if *dropped_pictures > 0 {
                    loses.push(format!("{dropped_pictures} 张嵌入图片会被忽略"));
                }
            } else {
                keeps.push(format!(
                    "Brings in {sheets} sheets, {formulas} formulas, {merges} merges, {charts} charts"
                ));
                if *dropped_charts > 0 {
                    loses.push(format!("{dropped_charts} unsupported chart(s) skipped"));
                }
                if *dropped_pictures > 0 {
                    loses.push(format!("{dropped_pictures} embedded picture(s) skipped"));
                }
            }
        }
        OfficeSummary::Csv { rows, columns } => {
            if zh {
                keeps.push(format!("将导入 {rows} 行 × {columns} 列数据表"));
            } else {
                keeps.push(format!("Brings in {rows} rows × {columns} columns"));
            }
        }
    }
    (keeps, loses)
}

impl Workbench {
    /// Panel on Artifacts page to preview (`officeSummary`) and open (`.docx`/`.pptx`/`.xlsx`/`.csv`)
    /// a project Office file as a linked artifact (`openOfficeFile`).
    pub(super) fn render_live_open_office_panel(
        &self,
        cx: &mut gpui::Context<Self>,
    ) -> Option<Div> {
        let draft = self.live_artifacts.open_office.as_ref()?;
        let t = self.theme;
        let busy = self.live_artifacts.is_action_busy();
        let projects = self.authorized_office_projects();

        let mut card = surface_card(t)
            .w_full()
            .min_w_0()
            .p(px(14.0))
            .gap(px(10.0))
            .child(
                row()
                    .w_full()
                    .min_w_0()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        row()
                            .gap(px(8.0))
                            .child(icon("File01Icon", 15.0, t.c("kind-document")))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr(
                                        "Open Office file as artifact",
                                        "将项目 Office 文件打开为产物",
                                    )),
                            ),
                    )
                    .child(
                        action_btn(
                            "live-art-office-close",
                            Some("Cancel01Icon"),
                            t.tr("Cancel", "取消"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_artifacts.open_office = None;
                            cx.notify();
                        })),
                    ),
            );

        if projects.len() > 1 {
            let mut proj_row = row().flex_wrap().gap(px(6.0));
            for (i, (p_path, p_name)) in projects.iter().enumerate() {
                let active = p_path == &draft.project_path;
                let next_p = p_path.clone();
                let next_n = p_name.clone();
                proj_row = proj_row.child(
                    chip_btn(("live-art-office-proj", i), p_name.clone(), active, t).on_click(
                        cx.listener(move |this, _, _, cx| {
                            if let Some(d) = &mut this.live_artifacts.open_office {
                                d.project_path = next_p.clone();
                                d.project_name = next_n.clone();
                                d.summary = None;
                                d.summary_error = None;
                            }
                            cx.notify();
                        }),
                    ),
                );
            }
            card = card.child(proj_row);
        }

        card = card
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-secondary"))
                    .child(if t.zh {
                        format!(
                            "项目「{}」内的相对路径（支持 .docx / .pptx / .xlsx / .csv）：",
                            draft.project_name
                        )
                    } else {
                        format!(
                            "Relative path inside “{}” (.docx, .pptx, .xlsx, or .csv):",
                            draft.project_name
                        )
                    }),
            )
            .child(
                row()
                    .w_full()
                    .gap(px(8.0))
                    .child(
                        row()
                            .flex_1()
                            .h(px(32.0))
                            .px(px(10.0))
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .bg(t.c("bg-app"))
                            .child(
                                Input::new(&draft.path_input)
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false)
                                    .w_full()
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-primary"))
                                    .px_0()
                                    .py_0(),
                            ),
                    )
                    .child(
                        action_btn(
                            "live-art-office-preview",
                            Some("ViewIcon"),
                            if draft.summary_loading {
                                t.tr("Checking…", "读取中…")
                            } else {
                                t.tr("Inspect file", "预览内容")
                            },
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.request_live_office_summary(cx);
                        })),
                    ),
            );

        if let Some(err) = draft.summary_error.as_deref() {
            card = card.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("danger"))
                    .child(artifact_error_label(err, t)),
            );
        } else if let Some(summary) = &draft.summary {
            let (keeps, loses) = format_office_summary_lines(summary, t.zh);
            let mut list = col()
                .w_full()
                .p(px(10.0))
                .gap(px(4.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-app"));
            for line in keeps {
                list = list.child(
                    row()
                        .gap(px(6.0))
                        .child(icon("Tick02Icon", 13.0, t.c("success")))
                        .child(
                            div()
                                .flex_1()
                                .whitespace_normal()
                                .text_size(px(12.0))
                                .text_color(t.c("text-primary"))
                                .child(line),
                        ),
                );
            }
            for line in loses {
                list = list.child(
                    row()
                        .gap(px(6.0))
                        .child(icon("Alert02Icon", 13.0, t.c("settings-warn-ink")))
                        .child(
                            div()
                                .flex_1()
                                .whitespace_normal()
                                .text_size(px(12.0))
                                .text_color(t.c("settings-warn-ink"))
                                .child(line),
                        ),
                );
            }
            card = card.child(list);
        }

        card = card.child(
            row()
                .w_full()
                .flex_wrap()
                .justify_between()
                .gap(px(8.0))
                .child(
                    row()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(t.c("text-secondary"))
                                .child(t.tr("When saving:", "存回方式：")),
                        )
                        .child(
                            seg_track(t)
                                .child(
                                    seg_btn(
                                        "live-art-office-mode-ask",
                                        t.tr("Ask first", "手动存回"),
                                        None,
                                        !draft.sync,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            if let Some(d) = &mut this.live_artifacts.open_office {
                                                d.sync = false;
                                            }
                                            cx.notify();
                                        },
                                    )),
                                )
                                .child(
                                    seg_btn(
                                        "live-art-office-mode-sync",
                                        t.tr("Keep synced", "自动同步"),
                                        None,
                                        draft.sync,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            if let Some(d) = &mut this.live_artifacts.open_office {
                                                d.sync = true;
                                            }
                                            cx.notify();
                                        },
                                    )),
                                ),
                        ),
                )
                .child(
                    action_btn(
                        "live-art-office-open-submit",
                        Some("Tick02Icon"),
                        if busy {
                            t.tr("Opening…", "正在打开…")
                        } else {
                            t.tr("Open as artifact", "打开为产物")
                        },
                        true,
                        t,
                    )
                    .when(busy, |el| el.opacity(0.55))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.submit_open_live_office_file(cx);
                    })),
                ),
        );

        Some(card)
    }

    /// Status strip for an artifact linked to an Office file (`officeFile`): Save back, Keep synced,
    /// Stop syncing, and external-change warning.
    pub(super) fn render_live_office_strip(
        &self,
        detail: &ArtifactDetail,
        office: &OfficeFileLink,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_artifacts.is_action_busy()
            || self.live_artifacts.stop_sync_in_flight.is_some();
        let can_act = detail.summary.deleted_at.is_none() && !detail.summary.editing && !busy;
        let file_name = office
            .path
            .rsplit('/')
            .next()
            .unwrap_or(&office.path)
            .to_owned();

        let mut bar = row()
            .w_full()
            .min_w_0()
            .flex_wrap()
            .justify_between()
            .gap(px(10.0))
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(icon("FolderMark", 14.0, t.c("kind-document")))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(if office.sync {
                                t.tr("Synced to Office file", "已同步到 Office 文件")
                            } else {
                                t.tr("Linked to Office file", "关联项目 Office 文件")
                            }),
                    )
                    .child(pill_badge(
                        office.path.clone(),
                        t.c("kind-document-tint"),
                        t.c("kind-document"),
                    ))
                    .when(office.stopped.as_deref() == Some("changed"), |el| {
                        el.child(pill_badge(
                            t.tr(
                                "Stopped: changed outside Kettu",
                                "已停止：文件在 Kettu 之外被改过",
                            ),
                            t.c("settings-warn-bg"),
                            t.c("settings-warn-ink"),
                        ))
                    }),
            );

        let mut btns = row().flex_wrap().gap(px(6.0)).child(
            action_btn(
                "live-art-save-back-once",
                Some("Upload04Icon"),
                if t.zh {
                    format!("存回 {file_name}")
                } else {
                    format!("Save back to {file_name}")
                },
                false,
                t,
            )
            .when(!can_act, |el| el.opacity(0.45))
            .on_click(cx.listener(move |this, _, _, cx| {
                if can_act {
                    this.request_live_artifact_save_back(false, cx);
                }
            })),
        );

        if office.sync {
            btns = btns.child(
                action_btn(
                    "live-art-office-stop-sync",
                    Some("Cancel01Icon"),
                    t.tr("Stop syncing", "停止同步"),
                    false,
                    t,
                )
                .when(!can_act, |el| el.opacity(0.45))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if can_act {
                        this.stop_live_artifact_sync(cx);
                    }
                })),
            );
        } else {
            btns = btns.child(
                action_btn(
                    "live-art-office-keep-sync",
                    Some("RefreshIcon"),
                    t.tr("Keep file synced", "保持文件同步"),
                    false,
                    t,
                )
                .when(!can_act, |el| el.opacity(0.45))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if can_act {
                        this.request_live_artifact_save_back(true, cx);
                    }
                })),
            );
        }

        bar = bar.child(btns);
        surface_card(t)
            .w_full()
            .min_w_0()
            .px(px(14.0))
            .py(px(10.0))
            .child(bar)
    }

    /// Upstream `SaveBackForm` confirmation (format ledger + "Don't ask again" + external conflict).
    pub(super) fn render_live_save_back_banner(&self, cx: &mut gpui::Context<Self>) -> Option<Div> {
        let mut out = col().w_full().min_w_0().gap(px(8.0));
        let mut any = false;
        let t = self.theme;

        if let Some(path) = self.live_artifacts.sync_stopped_notice.clone() {
            any = true;
            let file = path.rsplit('/').next().unwrap_or(&path).to_owned();
            let title = if t.zh {
                format!("{file} 在 Kettu 之外被改过，已停止同步")
            } else {
                format!("{file} changed outside Kettu; syncing stopped")
            };
            out = out.child(notice_banner(
                "Alert02Icon",
                title,
                t.tr(
                    "Future versions will not be written to this file until you save back again.",
                    "重新存回之前，新版本不会写进这个文件。",
                ),
                true,
                t,
                Some(
                    action_btn(
                        "live-art-sync-stopped-dismiss",
                        Some("Cancel01Icon"),
                        t.tr("Dismiss", "关闭"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_artifacts.sync_stopped_notice = None;
                        cx.notify();
                    }))
                    .into_any_element(),
                ),
            ));
        }

        if let Some(confirm) = self.live_artifacts.confirm_save_back.clone() {
            any = true;
            let busy = self.live_artifacts.is_action_busy();
            let file_name = confirm
                .file
                .path
                .rsplit('/')
                .next()
                .unwrap_or(&confirm.file.path)
                .to_owned();
            let title = if t.zh {
                format!("存回「{file_name}」？")
            } else {
                format!("Save back to “{file_name}”?")
            };
            let desc = if confirm.changed {
                if t.zh {
                    format!(
                        "Kettu 打开它或上次存回之后，它又被改过。用版本 {} 替换会丢掉那些修改。",
                        confirm.version
                    )
                } else {
                    format!(
                        "This file changed outside Kettu since it was opened or last saved. Replacing it with v{} will overwrite those changes.",
                        confirm.version
                    )
                }
            } else if t.zh {
                format!(
                    "用版本 {} 替换项目里的 {}。",
                    confirm.version, confirm.file.path
                )
            } else {
                format!(
                    "Replace {} in your project with version {}.",
                    confirm.file.path, confirm.version
                )
            };
            let (goes, stays) = save_back_ledger(&confirm.file.format, t.zh);

            let mut ledger = col()
                .w_full()
                .p(px(10.0))
                .gap(px(4.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-app"));
            for g in goes {
                ledger = ledger.child(
                    div()
                        .whitespace_normal()
                        .text_size(px(11.5))
                        .text_color(t.c("settings-warn-ink"))
                        .child(format!("− {g}")),
                );
            }
            for s in stays {
                ledger = ledger.child(
                    div()
                        .whitespace_normal()
                        .text_size(px(11.5))
                        .text_color(t.c("text-secondary"))
                        .child(format!("+ {s}")),
                );
            }

            out = out.child(
                surface_card(t)
                    .w_full()
                    .min_w_0()
                    .p(px(14.0))
                    .gap(px(8.0))
                    .border_color(if confirm.changed {
                        t.c("danger")
                    } else {
                        t.c("settings-warn-ink").opacity(0.32)
                    })
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(title),
                    )
                    .child(
                        div()
                            .whitespace_normal()
                            .text_size(px(12.0))
                            .text_color(t.c("text-secondary"))
                            .child(desc),
                    )
                    .child(ledger)
                    .child(
                        row()
                            .w_full()
                            .flex_wrap()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                chip_btn(
                                    "live-art-save-back-dont-ask",
                                    t.tr("Don’t ask again for this file", "这个文件不再询问"),
                                    confirm.dont_ask,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        if let Some(c) = &mut this.live_artifacts.confirm_save_back
                                        {
                                            c.dont_ask = !c.dont_ask;
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                row()
                                    .gap(px(6.0))
                                    .child(
                                        action_btn(
                                            "live-art-save-back-cancel",
                                            None,
                                            t.tr("Cancel", "取消"),
                                            false,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.live_artifacts.confirm_save_back = None;
                                                cx.notify();
                                            }),
                                        ),
                                    )
                                    .child(
                                        action_btn(
                                            "live-art-save-back-confirm",
                                            Some("Upload04Icon"),
                                            if busy {
                                                t.tr("Saving…", "正在存回…")
                                            } else if confirm.changed {
                                                t.tr("Replace anyway", "仍然存回")
                                            } else {
                                                t.tr("Save back", "存回")
                                            },
                                            true,
                                            t,
                                        )
                                        .when(busy, |el| el.opacity(0.55))
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.confirm_live_artifact_save_back(cx);
                                            }),
                                        ),
                                    ),
                            ),
                    ),
            );
        }

        any.then_some(out)
    }
}
