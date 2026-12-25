//! Space & Workspace Files view: grouped root (Notes / Inbox / Temp), subfolder
//! breadcrumb navigation, OS file drag-and-drop upload, scrollable text & verified
//! inline raster image previews, reveal, and clean.

use gpui::{
    ClipboardItem, Context, Div, ExternalPaths, FontWeight, MouseButton, ObjectFit, SharedString,
    div, img, prelude::*, px,
};
use gpui_component::input::Input;

use super::model::{FilePreviewSnapshot, SpaceEntry, format_bytes, space_part_label};
use crate::{
    Workbench,
    pages::kit::{action_btn, empty_card, pill_badge},
    settings::controls::{ghost_btn_small, secondary_btn_small},
    ui::{col, icon, row, scrollbar},
};

fn entry_icon(entry: &SpaceEntry, group: Option<&str>) -> &'static str {
    if entry.kind == "folder" {
        return "Folder01Icon";
    }
    let lower = entry.name.to_ascii_lowercase();
    if group == Some("notes") || lower.ends_with(".md") || lower.ends_with(".mdx") {
        return "Note01Icon";
    }
    if matches!(
        lower.rsplit_once('.').map(|(_, ext)| ext),
        Some("png" | "jpg" | "jpeg" | "webp" | "gif")
    ) {
        return "Image01Icon";
    }
    "File01Icon"
}

impl Workbench {
    fn space_can_reveal(&self) -> bool {
        self.live_bots
            .space
            .space_list
            .as_ref()
            .map_or(!self.is_remote_workspace(), |s| s.can_reveal)
    }

    fn wrap_space_drop_zone(&self, bot_id: &str, content: Div, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let bot_drop = bot_id.to_owned();
        content
            .drag_over::<ExternalPaths>(move |s, _, _, _| {
                s.rounded(px(8.0))
                    .border_1()
                    .border_color(t.c("border-strong"))
                    .bg(t.c("control-on-tint"))
            })
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                cx.stop_propagation();
                this.upload_dropped_space_files(bot_drop.clone(), paths, cx);
            }))
    }

    pub(super) fn render_space_files_section(&self, bot_id: &str, cx: &mut Context<Self>) -> Div {
        if let Some(preview) = self.live_bots.space.preview_file.clone() {
            return self.render_space_file_preview(bot_id, &preview, cx);
        }
        if let Some(loading_path) = self.live_bots.space.pending_preview_path.clone() {
            return self.render_space_file_preview_loading(&loading_path, cx);
        }

        let t = self.theme;
        let query = self
            .live_bots
            .space
            .file_search_input
            .as_ref()
            .map(|e| e.read(cx).value().trim().to_ascii_lowercase())
            .unwrap_or_default();

        let bot_add = bot_id.to_owned();
        let bot_reveal = bot_id.to_owned();
        let bot_clean = bot_id.to_owned();
        let cur_folder_reveal = self.live_bots.space.current_folder.clone();

        let mut toolbar = row()
            .w_full()
            .flex_wrap()
            .justify_between()
            .gap(px(8.0))
            .child(
                row()
                    .flex_1()
                    .min_w(px(180.0))
                    .h(px(30.0))
                    .px(px(9.0))
                    .gap(px(6.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .bg(t.c("bg-app"))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(icon("Search01Icon", 13.0, t.c("text-tertiary")))
                    .when_some(
                        self.live_bots.space.file_search_input.as_ref(),
                        |el, inp| {
                            el.child(
                                Input::new(inp)
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false)
                                    .w_full()
                                    .text_size(px(12.0))
                                    .px_0()
                                    .py_0(),
                            )
                        },
                    ),
            );

        let mut actions = row().flex_wrap().gap(px(6.0)).child(
            action_btn(
                "bot-space-add-file",
                Some("Upload01Icon"),
                t.tr("Add file", "添加文件"),
                false,
                t,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.pick_and_add_space_file(bot_add.clone(), cx);
            })),
        );

        if self.space_can_reveal() {
            actions = actions.child(
                action_btn(
                    "bot-space-reveal-folder",
                    Some("FolderOpenIcon"),
                    t.tr("Open folder", "打开文件夹"),
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.reveal_space_path(&bot_reveal, cur_folder_reveal.clone(), cx);
                })),
            );
        }

        if self.live_bots.space.total_space_files() > 0 {
            actions = actions.child(
                action_btn(
                    "bot-space-clean-all",
                    Some("Delete02Icon"),
                    t.tr("Clear workspace", "清空工作区"),
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.confirm_clean_space_all(bot_clean.clone(), window, cx);
                })),
            );
        }
        toolbar = toolbar.child(actions);

        if let Some(folder_path) = self.live_bots.space.current_folder.clone() {
            let sub = self.render_space_subfolder(bot_id, &folder_path, &query, toolbar, cx);
            return self.wrap_space_drop_zone(bot_id, sub, cx);
        }

        let Some(list) = self.live_bots.space.space_list.as_ref() else {
            return self.wrap_space_drop_zone(
                bot_id,
                col().w_full().gap(px(10.0)).child(toolbar).child(
                    div()
                        .text_size(px(12.0))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Loading Bot workspace…", "正在读取 Bot 工作区…")),
                ),
                cx,
            );
        };

        let total_files = list.notes.len() + list.inbox.len() + list.temp.len();
        let mut wrap = col().w_full().gap(px(10.0)).child(toolbar);

        if total_files == 0 {
            let empty = wrap.child(empty_card(
                "Folder01Icon",
                t.tr("No workspace files yet", "工作区还没有文件"),
                t.tr(
                    "Drop files here or click Add file to keep them in this Bot's inbox, or check back as it writes notes.",
                    "把文件拖到这里或点击「添加文件」交给 Bot 保管，也可以查看它写下的笔记与临时文件。",
                ),
                t,
            ));
            return self.wrap_space_drop_zone(bot_id, empty, cx);
        }

        let groups: [(&str, &str, &str, &[SpaceEntry]); 3] = [
            (
                "notes",
                t.tr("Notes", "笔记"),
                t.tr("Written by this Bot", "Bot 自己写的"),
                &list.notes,
            ),
            (
                "inbox",
                t.tr("Inbox", "你发来的"),
                t.tr("Files you sent", "对话、渠道和手动添加"),
                &list.inbox,
            ),
            (
                "temp",
                t.tr("Temp", "临时"),
                t.tr("Cleared after 7 days", "7 天后自动清理"),
                &list.temp,
            ),
        ];

        let mut shown_any = false;
        let mut row_idx = 0usize;
        for (key, title, hint, entries) in groups {
            let filtered: Vec<&SpaceEntry> = entries
                .iter()
                .filter(|e| query.is_empty() || e.name.to_ascii_lowercase().contains(&query))
                .collect();
            if filtered.is_empty() {
                continue;
            }
            shown_any = true;
            let mut section = col().w_full().gap(px(6.0)).child(
                row()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-secondary"))
                            .child(title),
                    )
                    .child(pill_badge(
                        filtered.len().to_string(),
                        t.c("bg-subtle"),
                        t.c("text-tertiary"),
                    ))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(t.c("text-tertiary"))
                            .child(hint),
                    ),
            );
            for entry in filtered {
                section = section.child(self.render_space_entry_row(
                    bot_id,
                    entry,
                    Some(key),
                    row_idx,
                    cx,
                ));
                row_idx += 1;
            }
            wrap = wrap.child(section);
        }

        if !shown_any {
            wrap = wrap.child(
                div()
                    .py(px(12.0))
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("No matching files.", "没有匹配的文件。")),
            );
        }

        let summary: SharedString = if t.zh {
            format!(
                "共 {total_files} 个顶层条目 · {} · 支持直接拖入文件上传",
                format_bytes(list.total_bytes)
            )
            .into()
        } else {
            format!(
                "{total_files} top-level item(s) · {} · Drop files here to upload",
                format_bytes(list.total_bytes)
            )
            .into()
        };
        let root = wrap.child(
            div()
                .pt(px(4.0))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .text_size(px(11.5))
                .text_color(t.c("text-tertiary"))
                .child(summary),
        );
        self.wrap_space_drop_zone(bot_id, root, cx)
    }

    fn render_space_subfolder(
        &self,
        bot_id: &str,
        folder_path: &str,
        query: &str,
        toolbar: Div,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let snapshot = self
            .live_bots
            .space
            .folder_list
            .as_ref()
            .filter(|f| f.current_path == folder_path);
        let parent = snapshot.and_then(|s| s.parent_path.clone());
        let bot_back = bot_id.to_owned();
        let bot_root = bot_id.to_owned();

        let mut crumbs = row()
            .flex_wrap()
            .gap(px(6.0))
            .child(secondary_btn_small(
                t,
                "bot-space-folder-back",
                t.tr("Back", "返回上级"),
                Some("ArrowLeft01Icon"),
                cx,
                move |this, _, cx| {
                    this.open_space_folder(&bot_back, parent.clone(), cx);
                },
            ))
            .child(ghost_btn_small(
                t,
                "bot-space-crumb-root",
                t.tr("Files", "文件"),
                cx,
                move |this, _, cx| {
                    this.open_space_folder(&bot_root, None, cx);
                },
            ));

        if let Some(snap) = snapshot {
            for (ci, crumb) in snap.breadcrumbs.iter().enumerate() {
                let label = crumb
                    .part
                    .as_deref()
                    .map(|p| space_part_label(p, t).to_owned())
                    .unwrap_or_else(|| crumb.segment.clone());
                let target_path = crumb.path.clone();
                let bot_nav = bot_id.to_owned();
                crumbs = crumbs
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child("/"),
                    )
                    .child(ghost_btn_small(
                        t,
                        ("bot-space-crumb", ci),
                        &label,
                        cx,
                        move |this, _, cx| {
                            this.open_space_folder(&bot_nav, Some(target_path.clone()), cx);
                        },
                    ));
            }
        }

        let mut wrap = col().w_full().gap(px(10.0)).child(crumbs).child(toolbar);

        let Some(snap) = snapshot else {
            return wrap.child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Loading folder…", "正在读取文件夹…")),
            );
        };

        let entries: Vec<&SpaceEntry> = snap
            .entries
            .iter()
            .filter(|e| query.is_empty() || e.name.to_ascii_lowercase().contains(query))
            .collect();

        if entries.is_empty() {
            return wrap.child(
                div()
                    .py(px(10.0))
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(if snap.entries.is_empty() {
                        t.tr("This folder is empty.", "此文件夹为空。")
                    } else {
                        t.tr("No matching files.", "没有匹配的文件。")
                    }),
            );
        }

        for (idx, entry) in entries.into_iter().enumerate() {
            wrap = wrap.child(self.render_space_entry_row(bot_id, entry, None, idx, cx));
        }
        wrap.child(
            div()
                .pt(px(4.0))
                .text_size(px(11.0))
                .text_color(t.c("text-tertiary"))
                .child(format_bytes(snap.total_bytes)),
        )
    }

    fn render_space_entry_row(
        &self,
        bot_id: &str,
        entry: &SpaceEntry,
        group: Option<&str>,
        idx: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let is_folder = entry.kind == "folder";
        let path_open = entry.path.clone();
        let path_clean = entry.path.clone();
        let bot_open = bot_id.to_owned();
        let bot_clean = bot_id.to_owned();

        let meta_text: SharedString = if is_folder {
            if t.zh {
                format!("{} 项", entry.item_count).into()
            } else {
                format!("{} item(s)", entry.item_count).into()
            }
        } else {
            format_bytes(entry.size).into()
        };

        row()
            .w_full()
            .justify_between()
            .gap(px(8.0))
            .px(px(10.0))
            .py(px(7.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-app"))
            .child(
                row()
                    .id(("bot-space-entry", idx))
                    .flex_1()
                    .min_w_0()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.85))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if is_folder {
                            this.open_space_folder(&bot_open, Some(path_open.clone()), cx);
                        } else {
                            this.read_space_file(&bot_open, path_open.clone(), cx);
                        }
                    }))
                    .child(icon(entry_icon(entry, group), 14.5, t.c("text-secondary")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .text_color(t.c("text-primary"))
                            .child(entry.name.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(t.c("text-tertiary"))
                            .child(meta_text),
                    )
                    .when(is_folder, |el| {
                        el.child(icon("ArrowRight01Icon", 13.0, t.c("text-tertiary")))
                    }),
            )
            .child(ghost_btn_small(
                t,
                ("bot-space-entry-del", idx),
                t.tr("Delete", "删除"),
                cx,
                move |this, _, cx| {
                    this.clean_space_item(&bot_clean, path_clean.clone(), cx);
                },
            ))
    }

    fn render_space_file_preview_loading(&self, path: &str, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let file_name = path.rsplit('/').next().unwrap_or(path).to_owned();
        col()
            .w_full()
            .gap(px(10.0))
            .child(
                row()
                    .w_full()
                    .gap(px(8.0))
                    .min_w_0()
                    .child(secondary_btn_small(
                        t,
                        "bot-space-preview-loading-back",
                        t.tr("Back", "返回"),
                        Some("ArrowLeft01Icon"),
                        cx,
                        |this, _, cx| {
                            this.clear_space_preview();
                            cx.notify();
                        },
                    ))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(file_name),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .px(px(12.0))
                    .py(px(14.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .bg(t.c("bg-app"))
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Loading file preview…", "正在加载文件预览…")),
            )
    }

    fn render_space_file_preview(
        &self,
        bot_id: &str,
        preview: &FilePreviewSnapshot,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let can_reveal = self.space_can_reveal();
        let file_name = preview
            .path
            .rsplit('/')
            .next()
            .unwrap_or(&preview.path)
            .to_owned();
        let copy_text = preview.content.clone();
        let save_name = file_name.clone();
        let save_text = preview.content.clone();
        let reveal_bot = bot_id.to_owned();
        let reveal_path = preview.path.clone();
        let clean_bot = bot_id.to_owned();
        let clean_path = preview.path.clone();

        let mut header_actions = row().flex_wrap().gap(px(6.0));
        if !preview.binary && !preview.content.is_empty() {
            header_actions = header_actions
                .child(secondary_btn_small(
                    t,
                    "bot-space-preview-copy",
                    t.tr("Copy", "复制内容"),
                    Some("Copy01Icon"),
                    cx,
                    move |this, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                        this.notice(
                            this.theme.tr("Copied file content.", "已复制文件内容。"),
                            cx,
                        );
                    },
                ))
                .child(secondary_btn_small(
                    t,
                    "bot-space-preview-save",
                    t.tr("Save as…", "另存为…"),
                    Some("Download04Icon"),
                    cx,
                    move |this, _, cx| {
                        this.save_preview_text_locally(save_name.clone(), save_text.clone(), cx);
                    },
                ));
        }
        if can_reveal {
            header_actions = header_actions.child(secondary_btn_small(
                t,
                "bot-space-preview-reveal",
                t.tr("Reveal", "打开所在文件夹"),
                Some("FolderOpenIcon"),
                cx,
                move |this, _, cx| {
                    this.reveal_space_path(&reveal_bot, Some(reveal_path.clone()), cx);
                },
            ));
        }
        header_actions = header_actions.child(ghost_btn_small(
            t,
            "bot-space-preview-delete",
            t.tr("Delete", "删除"),
            cx,
            move |this, _, cx| {
                this.clean_space_item(&clean_bot, clean_path.clone(), cx);
            },
        ));

        let head = row()
            .w_full()
            .flex_wrap()
            .justify_between()
            .gap(px(8.0))
            .child(
                row()
                    .gap(px(8.0))
                    .min_w_0()
                    .child(secondary_btn_small(
                        t,
                        "bot-space-preview-back",
                        t.tr("Back", "返回"),
                        Some("ArrowLeft01Icon"),
                        cx,
                        |this, _, cx| {
                            this.clear_space_preview();
                            cx.notify();
                        },
                    ))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(file_name),
                    )
                    .child(pill_badge(
                        format_bytes(preview.size),
                        t.c("bg-subtle"),
                        t.c("text-tertiary"),
                    ))
                    .when_some(preview.media_mime_type.as_ref(), |el, mime| {
                        el.child(pill_badge(
                            mime.clone(),
                            t.c("bg-subtle"),
                            t.c("text-tertiary"),
                        ))
                    }),
            )
            .child(header_actions);

        let image_matches =
            self.live_bots.space.preview_image_path.as_deref() == Some(preview.path.as_str());
        let decoded_image = image_matches
            .then_some(self.live_bots.space.preview_image.as_ref())
            .flatten();
        let decoding_image = image_matches && self.live_bots.space.preview_image_decoding;

        let body = if let Some(decoded) = decoded_image {
            let aspect_h = if decoded.width > 0 {
                (decoded.height as f32 / decoded.width as f32 * 480.0).clamp(120.0, 360.0)
            } else {
                240.0
            };
            col()
                .w_full()
                .p(px(12.0))
                .gap(px(8.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-app"))
                .items_center()
                .child(
                    img(decoded.image.clone())
                        .max_w_full()
                        .h(px(aspect_h))
                        .object_fit(ObjectFit::Contain)
                        .rounded(px(6.0)),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(t.c("text-tertiary"))
                        .child(format!("{} × {}", decoded.width, decoded.height)),
                )
        } else if decoding_image {
            div()
                .w_full()
                .p(px(14.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-app"))
                .text_size(px(12.0))
                .text_color(t.c("text-tertiary"))
                .child(t.tr("Decoding image preview…", "正在解码图片预览…"))
        } else if preview.binary {
            let label = if preview.media_too_large {
                if t.zh {
                    format!(
                        "图片体积较大（{}，超过 4 MB 原地预览上限）。{}",
                        format_bytes(preview.size),
                        if can_reveal {
                            "可点击「打开所在文件夹」使用系统应用查看。"
                        } else {
                            ""
                        }
                    )
                } else {
                    format!(
                        "Image is too large for inline preview ({}, over 4 MB).{}",
                        format_bytes(preview.size),
                        if can_reveal {
                            " Use Reveal to view it in your system app."
                        } else {
                            ""
                        }
                    )
                }
            } else {
                let kind_desc = preview
                    .media_mime_type
                    .as_deref()
                    .or(preview.media_kind.as_deref());
                match kind_desc {
                    Some(kind) if t.zh => format!(
                        "二进制/媒体文件（{kind}，{}），暂不支持原地预览。{}",
                        format_bytes(preview.size),
                        if can_reveal {
                            "可点击「打开所在文件夹」在系统应用中查看。"
                        } else {
                            ""
                        }
                    ),
                    Some(kind) => format!(
                        "Binary/media file ({kind}, {}). Inline preview is unavailable here.{}",
                        format_bytes(preview.size),
                        if can_reveal {
                            " Open the folder to view externally."
                        } else {
                            ""
                        }
                    ),
                    None if t.zh => format!(
                        "暂不支持原地预览此二进制文件（{}）。",
                        format_bytes(preview.size)
                    ),
                    None => format!(
                        "Inline preview is unavailable for this binary file ({}).",
                        format_bytes(preview.size)
                    ),
                }
            };
            div()
                .p(px(12.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-app"))
                .whitespace_normal()
                .text_size(px(12.0))
                .text_color(t.c("text-secondary"))
                .child(label)
        } else if preview.content.trim().is_empty() {
            div()
                .p(px(12.0))
                .text_size(px(12.0))
                .text_color(t.c("text-tertiary"))
                .child(t.tr("This file is empty.", "这个文件是空的。"))
        } else {
            let scroll = self.live_bots.space.preview_scroll.clone();
            div()
                .relative()
                .w_full()
                .h(px(360.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-app"))
                .overflow_hidden()
                .child(
                    div()
                        .id("bot-space-preview-scroll")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&scroll)
                        .p(px(10.0))
                        .pr(px(18.0))
                        .child(
                            div()
                                .w_full()
                                .font_family("JetBrains Mono")
                                .whitespace_normal()
                                .text_size(px(11.5))
                                .line_height(px(17.0))
                                .text_color(t.c("text-primary"))
                                .child(preview.content.clone()),
                        ),
                )
                .child(scrollbar("bot-space-preview-bar", &scroll, t))
        };

        col()
            .w_full()
            .gap(px(8.0))
            .child(head)
            .when(preview.truncated, |el| {
                el.child(
                    div()
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .bg(t.c("warning-tint"))
                        .text_size(px(11.5))
                        .text_color(t.c("warning"))
                        .child(t.tr(
                            "Preview truncated to the first 512 KB.",
                            "文件较大，仅预览前 512 KB。",
                        )),
                )
            })
            .child(body)
    }
}
