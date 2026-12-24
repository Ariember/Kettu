//! GPUI native preview surfaces for Office documents (DOCX/XLSX/PPTX/CSV), PDF pages,
//! audio waveform + native playback, video metadata, read-only agent files, and verified
//! outside-project paths.
use super::*;
use crate::files_live::{
    AudioDoc, DocxPreview, KETTU_NATIVE_PREVIEW, OfficeArtifactFormat, OfficeDoc, OutsidePathStat,
    PdfDoc, PptxPreview, StatKind, VideoDoc, XlsxPreview, file_exceeds_plugin_bytes,
    file_preview_subject, format_duration_ms,
};
use crate::market_live::slots::Entry;
use gpui::{AnyElement, Div, Role, Stateful};

pub(super) fn agent_file_banner(t: Theme) -> Div {
    row()
        .w_full()
        .flex_none()
        .px(px(10.))
        .py(px(6.))
        .gap(px(6.))
        .bg(t.c("bg-subtle"))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .child(icon("SquareLock02Icon", 13., t.c("text-secondary")))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(11.5))
                .text_color(t.c("text-secondary"))
                .child(t.tr(
                    "Agent session file (read-only)",
                    "智能体会话专属文件（只读）",
                )),
        )
}

pub(super) fn outside_focus_banner(
    index: usize,
    stat: &OutsidePathStat,
    local_actions: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let is_folder = stat.kind == StatKind::Folder;
    let path_str = stat.path.clone();
    let copy_path = path_str.clone();
    let reveal_path = path_str.clone();
    let open_path = path_str.clone();
    let media_path = path_str.clone();
    let attach_path = path_str.clone();
    let can_media_open = !is_folder
        && is_media_preview_path(&path_str)
        && crate::files_live::office_artifact_format(&path_str).is_none()
        && !path_str.to_ascii_lowercase().ends_with(".pdf");
    let label = if is_folder {
        t.tr("Outside project folder", "项目外文件夹")
    } else {
        t.tr("Outside project file", "项目外文件")
    };

    col()
        .w_full()
        .flex_none()
        .px(px(9.))
        .py(px(7.))
        .gap(px(5.))
        .bg(t.c("bg-subtle"))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .child(
            row()
                .w_full()
                .gap(px(5.))
                .child(icon(
                    if is_folder {
                        "Folder01Icon"
                    } else {
                        "File02Icon"
                    },
                    13.,
                    t.c("text-secondary"),
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(label),
                )
                .child(
                    icon_tool_btn("live-outside-close", "Cancel01Icon", false, false, t).on_click(
                        cx.listener(move |this, _, _, cx| {
                            if let Some(ws) = this.live_files.projects.get_mut(&index) {
                                ws.outside_focus = None;
                            }
                            cx.notify();
                        }),
                    ),
                ),
        )
        .child(
            div()
                .w_full()
                .truncate()
                .font_family(MONO_FONT)
                .text_size(px(11.))
                .text_color(t.c("text-secondary"))
                .child(path_str),
        )
        .child(
            row()
                .w_full()
                .flex_wrap()
                .gap(px(4.))
                .child(
                    pane_btn(
                        "live-outside-copy",
                        Some("Copy01Icon"),
                        t.tr("Copy path", "复制路径"),
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy_path.clone()));
                        this.notice(this.theme.tr("Path copied", "已复制路径"), cx);
                    })),
                )
                .when(local_actions, |d| {
                    d.child(
                        pane_btn(
                            "live-outside-reveal",
                            Some("FolderOpenIcon"),
                            if cfg!(target_os = "macos") {
                                t.tr("Show in Finder", "在访达中显示")
                            } else if cfg!(target_os = "windows") {
                                t.tr("Show in Explorer", "在资源管理器中显示")
                            } else {
                                t.tr("Reveal", "显示位置")
                            },
                            false,
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            actions::reveal_outside_path(this, index, reveal_path.clone(), cx);
                        })),
                    )
                    .when(!is_folder, |row_d| {
                        row_d.child(
                            pane_btn(
                                "live-outside-open",
                                Some("LinkSquare02Icon"),
                                t.tr("Open in default app", "默认应用打开"),
                                true,
                                false,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    actions::open_outside_path(this, index, open_path.clone(), cx);
                                },
                            )),
                        )
                    })
                    .child(
                        pane_btn(
                            "live-outside-attach",
                            Some("Attachment01Icon"),
                            t.tr("Attach", "作为附件"),
                            false,
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            actions::attach_outside_path_to_chat(
                                this,
                                index,
                                attach_path.clone(),
                                cx,
                            );
                        })),
                    )
                })
                .when(can_media_open, |d| {
                    d.child(
                        pane_btn(
                            "live-outside-media-open",
                            Some("ViewIcon"),
                            t.tr("Verify media", "校验预览"),
                            false,
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            actions::request_media_open(this, index, media_path.clone(), cx);
                        })),
                    )
                }),
        )
}

pub(super) fn office_open_bar(
    index: usize,
    path: String,
    format: OfficeArtifactFormat,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let kind_name = format.kind_label(t.zh);
    let open_label = if t.zh {
        format!("以{kind_name}打开")
    } else {
        format!("Open as {kind_name}")
    };
    let hint_text: SharedString = if format == OfficeArtifactFormat::Csv {
        t.tr(
            "Open as an editable spreadsheet artifact linked to this CSV.",
            "可转换为可编辑的电子表格文档并与当前 CSV 关联回写。",
        )
        .into()
    } else if t.zh {
        format!("当前为只读预览，可转换为{kind_name}进行编辑并保存回原文件。").into()
    } else {
        format!("Read-only preview. Open as {kind_name} to edit and save back.").into()
    };
    let open_path = path;

    row()
        .w_full()
        .flex_none()
        .flex_wrap()
        .px(px(10.))
        .py(px(6.))
        .gap(px(6.))
        .bg(t.c("bg-subtle"))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .when(format != OfficeArtifactFormat::Csv, |d| {
            d.child(
                row()
                    .flex_none()
                    .gap(px(4.))
                    .px(px(6.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .bg(t.c("bg-surface"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(icon("ViewIcon", 11.5, t.c("text-secondary")))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr("Read-only", "只读")),
                    ),
            )
        })
        .child(
            div()
                .flex_1()
                .min_w(px(140.))
                .text_size(px(11.5))
                .text_color(t.c("text-secondary"))
                .child(hint_text),
        )
        .child(
            pane_btn(
                "live-office-open-artifact",
                Some("StackStarIcon"),
                open_label,
                true,
                false,
                t,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                let Some(project) = this.panes.projects.get(index) else {
                    return;
                };
                let project_path = project.key.clone();
                let project_name = file_name(&project_path.replace('\\', "/")).to_owned();
                this.navigate(crate::Page::Artifacts, window, cx);
                this.start_open_live_office_file(
                    project_path,
                    project_name,
                    Some(open_path.clone()),
                    window,
                    cx,
                );
            })),
        )
}

pub(super) fn audio_stage(
    index: usize,
    path: &str,
    audio: &AudioDoc,
    local_actions: bool,
    can_attach: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let playing = audio.playing_seq.is_some();
    let toggle_path = path.to_owned();
    let open_path = path.to_owned();
    let reveal_path = path.to_owned();
    let attach_path = path.to_owned();
    let duration_str = format_duration_ms(audio.duration_ms);
    let khz = format!("{:.1} kHz", f64::from(audio.sample_rate) / 1000.0);
    let ch_label = if audio.channels == 1 {
        t.tr("Mono", "单声道")
    } else {
        t.tr("Stereo", "立体声")
    };
    let meta = format!(
        "{} · {duration_str} · {khz} · {ch_label} · {}",
        audio.mime_type,
        format_bytes(audio.size)
    );

    let mut wave_row = row()
        .w_full()
        .h(px(72.))
        .px(px(12.))
        .py(px(8.))
        .gap(px(3.))
        .items_center()
        .justify_center()
        .rounded(px(8.))
        .bg(t.c("bg-code-block"))
        .border_1()
        .border_color(t.c("border-subtle"));
    for &peak in &audio.peaks {
        let bar_h = (peak * 52.0).clamp(4.0, 52.0);
        wave_row = wave_row.child(
            div()
                .flex_1()
                .min_w(px(2.))
                .h(px(bar_h))
                .rounded(px(2.))
                .bg(if playing {
                    t.c("accent")
                } else {
                    t.c("text-tertiary").opacity(0.65)
                }),
        );
    }

    col()
        .flex_1()
        .min_h_0()
        .w_full()
        .items_center()
        .justify_center()
        .p(px(16.))
        .bg(t.c("bg-surface"))
        .child(
            col()
                .w_full()
                .max_w(px(460.))
                .p(px(16.))
                .gap(px(12.))
                .rounded(px(10.))
                .bg(t.c("bg-app"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(
                    row()
                        .w_full()
                        .gap(px(8.))
                        .child(icon("VolumeHighIcon", 18., t.c("accent")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(13.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-primary"))
                                .child(file_name(path).to_owned()),
                        )
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(12.))
                                .text_color(t.c("text-secondary"))
                                .child(duration_str),
                        ),
                )
                .child(wave_row)
                .when(audio.clipped, |d| {
                    d.child(
                        div()
                            .text_size(px(11.))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr(
                                "The waveform covers the first two minutes. Open the player for the full track.",
                                "波形预览仅包含前两分钟，打开播放器可收听完整音频。",
                            )),
                    )
                })
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("text-tertiary"))
                        .child(meta),
                )
                .child(
                    row()
                        .w_full()
                        .flex_wrap()
                        .gap(px(6.))
                        .child(
                            pane_btn(
                                "live-audio-play-toggle",
                                Some(if playing { "PauseIcon" } else { "PlayIcon" }),
                                if playing {
                                    t.tr("Stop", "停止")
                                } else {
                                    t.tr("Play preview", "播放预览")
                                },
                                true,
                                false,
                                t,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                actions::toggle_audio_playback(this, index, &toggle_path, cx);
                            })),
                        )
                        .when(local_actions, |d| {
                            d.child(
                                pane_btn(
                                    "live-audio-open-app",
                                    Some("LinkSquare02Icon"),
                                    t.tr("Open with default app", "使用默认应用打开"),
                                    false,
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    actions::open_in_default_app(
                                        this,
                                        index,
                                        open_path.clone(),
                                        cx,
                                    );
                                })),
                            )
                            .child(
                                pane_btn(
                                    "live-audio-reveal",
                                    Some("FolderOpenIcon"),
                                    t.tr("Reveal", "显示位置"),
                                    false,
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    reveal_in_file_manager(this, index, reveal_path.clone(), cx);
                                })),
                            )
                        })
                        .when(can_attach, |d| {
                            d.child(
                                pane_btn(
                                    "live-audio-attach",
                                    Some("Attachment01Icon"),
                                    t.tr("Attach to chat", "附加到聊天"),
                                    false,
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    actions::attach_project_file_to_chat(
                                        this,
                                        index,
                                        attach_path.clone(),
                                        cx,
                                    );
                                })),
                            )
                        }),
                ),
        )
        .into_any_element()
}

pub(super) fn video_stage(
    index: usize,
    path: &str,
    video: &VideoDoc,
    local_actions: bool,
    can_attach: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let open_path = path.to_owned();
    let reveal_path = path.to_owned();
    let attach_path = path.to_owned();
    let mut chips: Vec<String> = vec![video.container.to_string()];
    if let Some(ref vc) = video.video_codec {
        chips.push(vc.to_string());
    }
    if let Some(ref ac) = video.audio_codec {
        chips.push(ac.to_string());
    }
    if let Some((w, h)) = video.dimensions {
        chips.push(format!("{w} × {h}"));
    }
    if let Some(ms) = video.duration_ms {
        chips.push(format_duration_ms(ms));
    }
    chips.push(format_bytes(video.size));
    chips.push(video.mime_type.to_string());

    let mut chip_row = row().w_full().flex_wrap().gap(px(5.));
    for chip in chips {
        chip_row = chip_row.child(
            div()
                .px(px(6.))
                .py(px(2.))
                .rounded(px(5.))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .font_family(MONO_FONT)
                .text_size(px(11.))
                .text_color(t.c("text-secondary"))
                .child(chip),
        );
    }

    col()
        .flex_1()
        .min_h_0()
        .w_full()
        .items_center()
        .justify_center()
        .p(px(16.))
        .bg(t.c("bg-surface"))
        .child(
            col()
                .w_full()
                .max_w(px(460.))
                .p(px(16.))
                .gap(px(12.))
                .rounded(px(10.))
                .bg(t.c("bg-app"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(
                    col()
                        .w_full()
                        .h(px(120.))
                        .rounded(px(8.))
                        .bg(t.c("bg-code-block"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .items_center()
                        .justify_center()
                        .gap(px(6.))
                        .child(icon("PlayIcon", 26., t.c("accent")))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-primary"))
                                .child(file_name(path).to_owned()),
                        ),
                )
                .child(chip_row)
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("text-tertiary"))
                        .child(if video.size > crate::files_live::viewer::PLAYER_LIMIT {
                            t.tr(
                                "Videos over 128 MiB open in your system player.",
                                "超过 128 MiB 的视频请使用系统播放器打开。",
                            )
                        } else {
                            t.tr(
                                "Open the player to seek, pause or adjust volume.",
                                "打开播放器可拖动进度、暂停或调节音量。",
                            )
                        }),
                )
                .child(
                    row()
                        .w_full()
                        .flex_wrap()
                        .gap(px(6.))
                        .when(local_actions, |d| {
                            d.child(
                                pane_btn(
                                    "live-video-open-app",
                                    Some("LinkSquare02Icon"),
                                    t.tr("Open in video player", "使用默认播放器打开"),
                                    true,
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        actions::open_in_default_app(
                                            this,
                                            index,
                                            open_path.clone(),
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .child(
                                pane_btn(
                                    "live-video-reveal",
                                    Some("FolderOpenIcon"),
                                    t.tr("Reveal", "显示位置"),
                                    false,
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        reveal_in_file_manager(
                                            this,
                                            index,
                                            reveal_path.clone(),
                                            cx,
                                        );
                                    },
                                )),
                            )
                        })
                        .when(can_attach, |d| {
                            d.child(
                                pane_btn(
                                    "live-video-attach",
                                    Some("Attachment01Icon"),
                                    t.tr("Attach to chat", "附加到聊天"),
                                    false,
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        actions::attach_project_file_to_chat(
                                            this,
                                            index,
                                            attach_path.clone(),
                                            cx,
                                        );
                                    },
                                )),
                            )
                        }),
                ),
        )
        .into_any_element()
}

pub(super) fn pdf_stage(
    index: usize,
    path: &str,
    pdf: &PdfDoc,
    local_actions: bool,
    can_attach: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let open_path = path.to_owned();
    let attach_path = path.to_owned();
    let prev_path = path.to_owned();
    let next_path = path.to_owned();
    let total_extracted = pdf.pages.len();
    let page_num = pdf.active_page.min(total_extracted.saturating_sub(1));
    let mut meta_parts = Vec::new();
    if let Some(ref ver) = pdf.version {
        meta_parts.push(format!("PDF {ver}"));
    } else {
        meta_parts.push("PDF".to_owned());
    }
    if pdf.page_count > 0 {
        if t.zh {
            meta_parts.push(format!("共 {} 页", pdf.page_count));
        } else {
            meta_parts.push(format!("{} pages", pdf.page_count));
        }
    }
    meta_parts.push(format_bytes(pdf.size));
    if let Some(ref title) = pdf.title {
        meta_parts.push(title.to_string());
    }
    if let Some(ref author) = pdf.author {
        meta_parts.push(author.to_string());
    }

    let toolbar =
        row()
            .w_full()
            .flex_none()
            .flex_wrap()
            .px(px(10.))
            .py(px(6.))
            .gap(px(6.))
            .bg(t.c("bg-subtle"))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(icon("Book02Icon", 13., t.c("text-secondary")))
            .child(
                div()
                    .flex_1()
                    .min_w(px(120.))
                    .truncate()
                    .text_size(px(11.5))
                    .text_color(t.c("text-secondary"))
                    .child(meta_parts.join(" · ")),
            )
            .when(total_extracted > 1, |d| {
                d.child(
                    icon_tool_btn("live-pdf-prev", "ArrowLeft01Icon", false, page_num == 0, t)
                        .when(page_num > 0, |b| {
                            b.on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(Document::Pdf(doc)) = this
                                    .live_files
                                    .projects
                                    .entry(index)
                                    .or_default()
                                    .documents
                                    .get_mut(&prev_path)
                                {
                                    doc.step_page(false);
                                }
                                cx.notify();
                            }))
                        }),
                )
                .child(
                    div()
                        .font_family(MONO_FONT)
                        .text_size(px(11.))
                        .text_color(t.c("text-secondary"))
                        .child(format!("{}/{total_extracted}", page_num + 1)),
                )
                .child(
                    icon_tool_btn(
                        "live-pdf-next",
                        "ArrowRight01Icon",
                        false,
                        page_num + 1 >= total_extracted,
                        t,
                    )
                    .when(page_num + 1 < total_extracted, |b| {
                        b.on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(Document::Pdf(doc)) = this
                                .live_files
                                .projects
                                .entry(index)
                                .or_default()
                                .documents
                                .get_mut(&next_path)
                            {
                                doc.step_page(true);
                            }
                            cx.notify();
                        }))
                    }),
                )
            })
            .when(local_actions, |d| {
                d.child(
                    pane_btn(
                        "live-pdf-open-app",
                        Some("LinkSquare02Icon"),
                        t.tr("Open PDF", "默认应用打开"),
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        actions::open_in_default_app(this, index, open_path.clone(), cx);
                    })),
                )
            })
            .when(can_attach, |d| {
                d.child(
                    pane_btn(
                        "live-pdf-attach",
                        Some("Attachment01Icon"),
                        t.tr("Attach", "附加"),
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        actions::attach_project_file_to_chat(this, index, attach_path.clone(), cx);
                    })),
                )
            });

    let body: AnyElement = if pdf.encrypted {
        col()
            .flex_1()
            .min_h_0()
            .w_full()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .p(px(16.))
            .child(icon("SquareLock02Icon", 22., t.c("text-disabled")))
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("text-secondary"))
                    .child(t.tr(
                        "This PDF is encrypted. Open it in your default PDF viewer.",
                        "此 PDF 已加密，请使用系统默认 PDF 阅读器打开。",
                    )),
            )
            .into_any_element()
    } else if let Some(page) = pdf.pages.get(page_num) {
        let content = col()
            .w_full()
            .max_w(px(740.))
            .p(px(16.))
            .gap(px(10.))
            .rounded(px(8.))
            .bg(t.c("bg-app"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(
                div()
                    .text_size(px(11.))
                    .font_family(MONO_FONT)
                    .text_color(t.c("text-tertiary"))
                    .child(if t.zh {
                        format!("第 {} 页（提取文本预览）", page.number)
                    } else {
                        format!("Page {} (extracted text preview)", page.number)
                    }),
            )
            .child(
                div()
                    .w_full()
                    .text_size(px(12.5))
                    .line_height(px(20.))
                    .text_color(t.c("text-primary"))
                    .child(page.text.clone()),
            )
            .when(pdf.truncated, |d| {
                d.child(
                    div()
                        .text_size(px(11.))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr(
                        "Preview truncated for large PDF. Open in default app for complete pages.",
                        "PDF 较大，仅展示前段页面文本预览，完整内容请用默认应用打开。",
                    )),
                )
            });
        div()
            .id(("live-pdf-scroll", index))
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scrollbar()
            .bg(t.c("bg-code-block"))
            .child(
                div()
                    .w_full()
                    .p(px(14.))
                    .flex()
                    .justify_center()
                    .child(content),
            )
            .into_any_element()
    } else {
        col()
            .flex_1()
            .min_h_0()
            .w_full()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .p(px(16.))
            .child(icon("Book02Icon", 22., t.c("text-disabled")))
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("text-secondary"))
                    .child(t.tr(
                        "No extractable text stream found (scanned or image-only PDF).",
                        "未检测到可提取的文本流（可能为扫描版或纯图片 PDF）。",
                    )),
            )
            .into_any_element()
    };

    col()
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_hidden()
        .child(toolbar)
        .child(body)
        .into_any_element()
}

pub(super) fn office_stage(
    index: usize,
    path: &str,
    office: &OfficeDoc,
    local_actions: bool,
    can_attach: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let bar = office_open_bar(index, path.to_owned(), office.format(), t, cx);
    let body: AnyElement = match office {
        OfficeDoc::Docx(docx) => render_docx_body(index, docx, t),
        OfficeDoc::Xlsx(xlsx) => render_xlsx_body(index, path, xlsx, t, cx),
        OfficeDoc::Pptx(pptx) => render_pptx_body(index, path, pptx, t, cx),
    };
    let open_path = path.to_owned();
    let attach_path = path.to_owned();
    let footer_meta = match office {
        OfficeDoc::Docx(d) => {
            if t.zh {
                format!(
                    "{} · {} 个标题 · {} 个表格",
                    format_bytes(d.size),
                    d.headings,
                    d.table_count
                )
            } else {
                format!(
                    "{} · {} heading(s) · {} table(s)",
                    format_bytes(d.size),
                    d.headings,
                    d.table_count
                )
            }
        }
        OfficeDoc::Xlsx(x) => {
            if t.zh {
                format!("{} · {} 个工作表", format_bytes(x.size), x.sheets.len())
            } else {
                format!("{} · {} sheet(s)", format_bytes(x.size), x.sheets.len())
            }
        }
        OfficeDoc::Pptx(p) => {
            if t.zh {
                format!("{} · 共 {} 页幻灯片", format_bytes(p.size), p.total_slides)
            } else {
                format!("{} · {} slide(s)", format_bytes(p.size), p.total_slides)
            }
        }
    };
    let footer = row()
        .flex_none()
        .w_full()
        .px(px(10.))
        .py(px(5.))
        .gap(px(6.))
        .border_t_1()
        .border_color(t.c("border-subtle"))
        .bg(t.c("bg-app"))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(11.))
                .text_color(t.c("text-tertiary"))
                .child(footer_meta),
        )
        .when(local_actions, |d| {
            d.child(
                pane_btn(
                    "live-office-open-default",
                    Some("LinkSquare02Icon"),
                    t.tr("Open with default app", "使用默认应用打开"),
                    false,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    actions::open_in_default_app(this, index, open_path.clone(), cx);
                })),
            )
        })
        .when(can_attach, |d| {
            d.child(
                pane_btn(
                    "live-office-attach",
                    Some("Attachment01Icon"),
                    t.tr("Attach", "附加"),
                    false,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    actions::attach_project_file_to_chat(this, index, attach_path.clone(), cx);
                })),
            )
        });

    col()
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_hidden()
        .child(bar)
        .child(body)
        .child(footer)
        .into_any_element()
}

fn render_docx_body(index: usize, docx: &DocxPreview, t: Theme) -> AnyElement {
    let mut page = col()
        .w_full()
        .max_w(px(740.))
        .p(px(16.))
        .gap(px(8.))
        .rounded(px(8.))
        .bg(t.c("bg-app"))
        .border_1()
        .border_color(t.c("border-subtle"));

    if docx.blocks.is_empty() && docx.tables.is_empty() {
        page = page.child(
            div()
                .text_size(px(12.5))
                .text_color(t.c("text-tertiary"))
                .child(t.tr("Document appears empty.", "文档内容为空。")),
        );
    } else {
        for block in &docx.blocks {
            let (size, weight) = match block.heading {
                1 => (16.5, FontWeight::SEMIBOLD),
                2 => (14.5, FontWeight::SEMIBOLD),
                3..=6 => (13.0, FontWeight::MEDIUM),
                _ => (12.5, FontWeight::NORMAL),
            };
            page = page.child(
                div()
                    .w_full()
                    .text_size(px(size))
                    .font_weight(weight)
                    .line_height(px(size * 1.55))
                    .text_color(t.c("text-primary"))
                    .child(block.text.clone()),
            );
        }
        for table in &docx.tables {
            let mut tbl = col()
                .w_full()
                .rounded(px(6.))
                .border_1()
                .border_color(t.c("border-subtle"))
                .overflow_hidden();
            for (r_idx, row_cells) in table.iter().enumerate() {
                let mut tr = row()
                    .w_full()
                    .when(r_idx == 0, |d| d.bg(t.c("bg-subtle")))
                    .when(r_idx > 0, |d| {
                        d.border_t_1().border_color(t.c("border-subtle"))
                    });
                for cell in row_cells {
                    tr = tr.child(
                        div()
                            .flex_1()
                            .min_w(px(60.))
                            .px(px(6.))
                            .py(px(4.))
                            .text_size(px(11.5))
                            .text_color(t.c("text-primary"))
                            .child(cell.clone()),
                    );
                }
                tbl = tbl.child(tr);
            }
            page = page.child(tbl);
        }
    }
    if docx.truncated {
        page = page.child(
            div()
                .text_size(px(11.))
                .text_color(t.c("text-tertiary"))
                .child(t.tr(
                    "Preview truncated for large document.",
                    "文档较大，预览已截断。",
                )),
        );
    }
    div()
        .id(("live-docx-scroll", index))
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scrollbar()
        .bg(t.c("bg-code-block"))
        .child(
            div()
                .w_full()
                .p(px(14.))
                .flex()
                .justify_center()
                .child(page),
        )
        .into_any_element()
}

fn render_xlsx_body(
    index: usize,
    path: &str,
    xlsx: &XlsxPreview,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let active_idx = xlsx.active_sheet.min(xlsx.sheets.len().saturating_sub(1));
    let mut tabs = row()
        .w_full()
        .flex_none()
        .px(px(8.))
        .py(px(4.))
        .gap(px(4.))
        .bg(t.c("bg-app"))
        .border_b_1()
        .border_color(t.c("border-subtle"));
    for (s_idx, sheet) in xlsx.sheets.iter().enumerate() {
        let p = path.to_owned();
        let active = s_idx == active_idx;
        let id: SharedString = format!("live-xlsx-sheet-{index}-{s_idx}").into();
        tabs = tabs.child(
            div()
                .id(id)
                .px(px(8.))
                .py(px(3.))
                .rounded(px(5.))
                .cursor_pointer()
                .text_size(px(11.5))
                .when(active, |d| {
                    d.bg(t.c("bg-selected"))
                        .text_color(t.c("text-primary"))
                        .font_weight(FontWeight::MEDIUM)
                })
                .when(!active, |d| {
                    d.text_color(t.c("text-secondary"))
                        .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(Document::Office(OfficeDoc::Xlsx(doc))) = this
                        .live_files
                        .projects
                        .entry(index)
                        .or_default()
                        .documents
                        .get_mut(&p)
                    {
                        doc.active_sheet = s_idx;
                    }
                    cx.notify();
                }))
                .child(sheet.name.clone()),
        );
    }

    let mut grid = col().w_full().bg(t.c("bg-surface"));
    if let Some(sheet) = xlsx.sheets.get(active_idx) {
        if sheet.rows.is_empty() {
            grid = grid.child(
                div()
                    .p(px(14.))
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Empty worksheet.", "工作表为空。")),
            );
        } else {
            for (r_idx, row_cells) in sheet.rows.iter().enumerate() {
                let mut tr = row()
                    .w_full()
                    .when(r_idx == 0, |d| d.bg(t.c("bg-subtle")))
                    .border_b_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .flex_none()
                            .w(px(34.))
                            .px(px(5.))
                            .py(px(3.))
                            .font_family(MONO_FONT)
                            .text_size(px(10.5))
                            .text_color(t.c("text-disabled"))
                            .child(format!("{}", r_idx + 1)),
                    );
                for cell in row_cells {
                    tr = tr.child(
                        div()
                            .flex_1()
                            .min_w(px(72.))
                            .px(px(6.))
                            .py(px(3.))
                            .border_l_1()
                            .border_color(t.c("border-subtle"))
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(t.c("text-primary"))
                            .child(cell.clone()),
                    );
                }
                grid = grid.child(tr);
            }
            if sheet.truncated || xlsx.truncated {
                grid = grid.child(
                    div()
                        .px(px(10.))
                        .py(px(6.))
                        .text_size(px(11.))
                        .text_color(t.c("text-tertiary"))
                        .child(if t.zh {
                            format!(
                                "显示前 {} 行（共 {} 行 × {} 列）。点击“以电子表格打开”查看完整内容。",
                                sheet.rows.len(),
                                sheet.total_rows,
                                sheet.total_cols
                            )
                        } else {
                            format!(
                                "Showing first {} rows ({} rows × {} cols total). Open as Sheet for full workbook.",
                                sheet.rows.len(),
                                sheet.total_rows,
                                sheet.total_cols
                            )
                        }),
                );
            }
        }
    }

    col()
        .flex_1()
        .min_h_0()
        .w_full()
        .child(tabs)
        .child(
            div()
                .id(("live-xlsx-scroll", index))
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scrollbar()
                .child(grid),
        )
        .into_any_element()
}

fn render_pptx_body(
    index: usize,
    path: &str,
    pptx: &PptxPreview,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let total = pptx.slides.len();
    let cur = pptx.active_slide.min(total.saturating_sub(1));
    let prev_path = path.to_owned();
    let next_path = path.to_owned();
    let notes_path = path.to_owned();
    let has_notes = pptx
        .slides
        .get(cur)
        .and_then(|s| s.notes.as_ref())
        .is_some();

    let nav = row()
        .w_full()
        .flex_none()
        .px(px(10.))
        .py(px(5.))
        .gap(px(6.))
        .bg(t.c("bg-app"))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .child(
            icon_tool_btn("live-pptx-prev", "ArrowLeft01Icon", false, cur == 0, t).when(
                cur > 0,
                |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(Document::Office(OfficeDoc::Pptx(doc))) = this
                            .live_files
                            .projects
                            .entry(index)
                            .or_default()
                            .documents
                            .get_mut(&prev_path)
                        {
                            doc.step_slide(false);
                        }
                        cx.notify();
                    }))
                },
            ),
        )
        .child(
            div()
                .font_family(MONO_FONT)
                .text_size(px(11.5))
                .text_color(t.c("text-secondary"))
                .child(if total == 0 {
                    "0/0".to_owned()
                } else {
                    format!("{}/{}", cur + 1, total)
                }),
        )
        .child(
            icon_tool_btn(
                "live-pptx-next",
                "ArrowRight01Icon",
                false,
                cur + 1 >= total,
                t,
            )
            .when(cur + 1 < total, |b| {
                b.on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(Document::Office(OfficeDoc::Pptx(doc))) = this
                        .live_files
                        .projects
                        .entry(index)
                        .or_default()
                        .documents
                        .get_mut(&next_path)
                    {
                        doc.step_slide(true);
                    }
                    cx.notify();
                }))
            }),
        )
        .child(div().flex_1())
        .when(has_notes, |d| {
            d.child(
                pane_btn(
                    "live-pptx-notes-toggle",
                    None,
                    t.tr("Speaker notes", "演讲者备注"),
                    pptx.show_notes,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(Document::Office(OfficeDoc::Pptx(doc))) = this
                        .live_files
                        .projects
                        .entry(index)
                        .or_default()
                        .documents
                        .get_mut(&notes_path)
                    {
                        doc.show_notes = !doc.show_notes;
                    }
                    cx.notify();
                })),
            )
        });

    let mut card = col()
        .w_full()
        .max_w(px(720.))
        .min_h(px(260.))
        .p(px(20.))
        .gap(px(10.))
        .rounded(px(10.))
        .bg(t.c("bg-app"))
        .border_1()
        .border_color(t.c("border-subtle"));

    if let Some(slide) = pptx.slides.get(cur) {
        if let Some(ref title) = slide.title {
            card = card.child(
                div()
                    .w_full()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-primary"))
                    .child(title.clone()),
            );
        }
        if slide.blocks.is_empty() && slide.title.is_none() {
            card = card.child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "Slide contains visual elements only.",
                        "此页幻灯片仅包含视觉图形元素。",
                    )),
            );
        } else {
            for block in &slide.blocks {
                card = card.child(
                    div()
                        .w_full()
                        .text_size(px(13.))
                        .line_height(px(20.))
                        .text_color(t.c("text-primary"))
                        .child(block.clone()),
                );
            }
        }
        if pptx.show_notes
            && let Some(ref notes) = slide.notes
        {
            card = card.child(
                col()
                    .w_full()
                    .mt(px(8.))
                    .pt(px(8.))
                    .gap(px(4.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Speaker notes", "演讲者备注")),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("text-secondary"))
                            .child(notes.clone()),
                    ),
            );
        }
    } else {
        card = card.child(
            div()
                .text_size(px(12.5))
                .text_color(t.c("text-tertiary"))
                .child(t.tr("Presentation has no slides.", "演示文稿中没有幻灯片。")),
        );
    }
    if pptx.truncated {
        card = card.child(
            div()
                .text_size(px(11.))
                .text_color(t.c("text-tertiary"))
                .child(t.tr(
                    "Large presentation preview is truncated. Open as Slides for full deck.",
                    "演示文稿较大，预览已截断，点击“以幻灯片打开”查看完整内容。",
                )),
        );
    }

    col()
        .flex_1()
        .min_h_0()
        .w_full()
        .child(nav)
        .child(
            div()
                .id(("live-pptx-scroll", index))
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scrollbar()
                .bg(t.c("bg-code-block"))
                .child(
                    div()
                        .w_full()
                        .p(px(16.))
                        .flex()
                        .justify_center()
                        .child(card),
                ),
        )
        .into_any_element()
}

pub(super) struct FilePreviewMenuCtx {
    pub index: usize,
    pub ext_key: String,
    pub entries: Vec<Entry>,
    pub shown_key: Option<String>,
}

pub(super) struct FilePreviewStageCtx {
    pub row: usize,
    pub project_root: String,
    pub path: String,
    pub session_id: Option<String>,
    pub entry: Entry,
    pub revision: String,
    pub size: Option<u64>,
    pub is_text: bool,
}

/// Renders the `file.preview` dropdown trigger button in the Files stage header
/// (matches upstream `PreviewChoiceMenu` trigger).
pub(super) fn preview_choice_trigger(
    index: usize,
    shown: Option<&Entry>,
    menu_open: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let label: SharedString = shown
        .map(|entry| SharedString::from(entry.title.clone()))
        .unwrap_or_else(|| SharedString::from(t.tr("Kettu preview", "原生预览")));
    let active_plugin = shown.is_some();

    row()
        .id("live-preview-choice-toggle")
        .role(Role::Button)
        .aria_label(t.tr("Preview with", "选择预览方式"))
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.border_1().border_color(t.c("focus-ring-color")))
        .flex_none()
        .h(px(24.))
        .px(px(6.))
        .gap(px(4.))
        .rounded(px(6.))
        .cursor_pointer()
        .when(menu_open || active_plugin, |d| d.bg(t.c("bg-selected")))
        .when(!menu_open && !active_plugin, |d| {
            d.hover(|s| s.bg(t.c("bg-hover")))
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            let ws = this.live_files.projects.entry(index).or_default();
            ws.preview_menu_open = !ws.preview_menu_open;
            if ws.preview_menu_open {
                ws.stage_menu_open = false;
                ws.encoding_menu_open = false;
            }
            cx.notify();
        }))
        .when(active_plugin, |d| {
            d.child(icon("PuzzleIcon", 12.5, t.c("control-on")))
        })
        .child(
            div()
                .max_w(px(120.))
                .truncate()
                .text_size(px(11.5))
                .text_color(t.c(if active_plugin {
                    "text-primary"
                } else {
                    "text-secondary"
                }))
                .child(label),
        )
        .child(icon("ArrowDown01Icon", 11.5, t.c("text-tertiary")))
}

/// Renders the `file.preview` dropdown list switching between Kettu's native preview and
/// matching plugin preview entries.
pub(super) fn preview_choice_menu(
    ctx: FilePreviewMenuCtx,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let index = ctx.index;
    let native_active = ctx.shown_key.is_none();
    let native_ext = ctx.ext_key.clone();

    let mut menu = col()
        .w_full()
        .flex_none()
        .px(px(8.))
        .py(px(6.))
        .gap(px(2.))
        .bg(t.c("bg-subtle"))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .child(
            div()
                .px(px(6.))
                .pb(px(2.))
                .text_size(px(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-tertiary"))
                .child(t.tr("Preview with", "预览方式")),
        )
        .child(
            row()
                .id("live-preview-choice-kettu")
                .role(Role::Button)
                .aria_label(t.tr("Kettu preview", "Kettu 原生预览"))
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.border_1().border_color(t.c("focus-ring-color")))
                .w_full()
                .px(px(6.))
                .py(px(4.))
                .gap(px(6.))
                .rounded(px(5.))
                .cursor_pointer()
                .when(native_active, |d| d.bg(t.c("bg-selected")))
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.live_files
                        .plugin_slots
                        .preview_choices
                        .insert(native_ext.clone(), KETTU_NATIVE_PREVIEW.to_owned());
                    if let Some(ws) = this.live_files.projects.get_mut(&index) {
                        ws.preview_menu_open = false;
                    }
                    cx.notify();
                }))
                .child(div().w(px(13.)).flex_none().when(native_active, |d| {
                    d.child(icon("Tick02Icon", 12.5, t.c("control-on")))
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(t.c("text-primary"))
                        .child(t.tr("Kettu preview", "Kettu 原生预览")),
                ),
        );

    for (entry_idx, entry) in ctx.entries.into_iter().enumerate() {
        let is_selected = ctx.shown_key.as_deref() == Some(entry.key.as_str());
        let item_ext = ctx.ext_key.clone();
        let click_entry = entry.clone();
        let title: SharedString = entry.title.clone().into();
        let plugin_name: SharedString = entry.plugin_name.clone().into();

        menu = menu.child(
            row()
                .id(("live-preview-choice-plugin", entry_idx))
                .role(Role::Button)
                .aria_label(title.clone())
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.border_1().border_color(t.c("focus-ring-color")))
                .w_full()
                .px(px(6.))
                .py(px(4.))
                .gap(px(6.))
                .rounded(px(5.))
                .cursor_pointer()
                .when(is_selected, |d| d.bg(t.c("bg-selected")))
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.live_files
                        .plugin_slots
                        .preview_choices
                        .insert(item_ext.clone(), click_entry.key.clone());
                    if let Some(ws) = this.live_files.projects.get_mut(&index) {
                        ws.preview_menu_open = false;
                    }
                    cx.notify();
                }))
                .child(div().w(px(13.)).flex_none().when(is_selected, |d| {
                    d.child(icon("Tick02Icon", 12.5, t.c("control-on")))
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(t.c("text-primary"))
                        .child(title),
                )
                .child(
                    div()
                        .flex_none()
                        .max_w(px(120.))
                        .truncate()
                        .text_size(px(11.))
                        .text_color(t.c("text-tertiary"))
                        .child(plugin_name),
                ),
        );
    }

    menu
}

pub(super) fn plugin_file_preview_stage(
    ctx: FilePreviewStageCtx,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let subject = file_preview_subject(
        &ctx.entry,
        &ctx.project_root,
        &ctx.path,
        ctx.session_id.as_deref(),
    );
    col()
        .id(("plugin-file-preview", ctx.row))
        .overflow_y_scroll()
        .flex_1()
        .min_h_0()
        .w_full()
        .min_w_0()
        .gap(px(6.))
        .p(px(8.))
        .when(ctx.size.is_some_and(file_exceeds_plugin_bytes), |d| {
            let note = if ctx.is_text {
                t.tr(
                    "Only the first 600 KB of text is available to the plugin.",
                    "插件只能读取前 600 KB 文本。",
                )
            } else {
                t.tr(
                    "This binary file exceeds the 600 KB plugin limit.",
                    "该二进制文件超出插件的 600 KB 限制。",
                )
            };
            d.child(
                div()
                    .text_size(px(12.))
                    .text_color(t.c("text-secondary"))
                    .child(note),
            )
        })
        .child(Workbench::inline_plugin_slot(
            ctx.row,
            format!("file-{}-{}", ctx.path, ctx.revision),
            ctx.entry,
            subject,
            cx,
        ))
        .into_any_element()
}
