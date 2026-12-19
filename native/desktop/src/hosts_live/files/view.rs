//! Computer detail row and the modal above the Settings window.
mod content;

use super::{Browser, Delivery, HostItem, Intent, Phase};
use crate::{
    Workbench,
    hosts_live::view::{button, styled_input},
    settings::controls::{danger_btn, ghost_btn, primary_btn, secondary_btn, setting_row},
    ui::{Theme, col, icon, row},
    usage_live::format_bytes_compact,
};
use gpui::{Context, Div, FontWeight, Role, Window, div, prelude::*, px, relative};
use gpui_component::input::{InputEvent, TextareaState};

fn inactive(t: Theme, label: &str, glyph: &'static str, outline: bool) -> Div {
    row()
        .h(px(30.))
        .px(px(if outline { 11. } else { 8. }))
        .gap(px(6.))
        .rounded(px(7.))
        .when(outline, |d| {
            d.bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-default"))
        })
        .text_color(t.c(if outline { "shell-ink" } else { "shell-muted" }))
        .opacity(0.45)
        .child(icon(glyph, 14., t.c("shell-muted")))
        .child(label.to_owned())
}

impl Workbench {
    pub(crate) fn computer_files(&self, host: &HostItem, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let browse = t.setting("hosts.page.files.browse");
        let send = t.setting("hosts.page.files.send");
        let id = host.id.clone();
        let mut controls = row().flex_wrap().gap(px(6.));
        if host.online && host.generation.is_some() && self.services_ready() {
            let other = id.clone();
            controls = controls
                .child(secondary_btn(
                    t,
                    "computer-browse",
                    browse,
                    Some("FolderOpenIcon"),
                    cx,
                    move |app, window, cx| {
                        app.files_open(&id, true, window, cx);
                    },
                ))
                .child(
                    button(t, "computer-send", send)
                        .h(px(30.))
                        .rounded(px(7.))
                        .px(px(8.))
                        .gap(px(6.))
                        .text_color(t.c("shell-muted"))
                        .hover(|s| s.bg(t.c("shell-hover")).text_color(t.c("shell-ink")))
                        .on_click(cx.listener(move |app, _, window, cx| {
                            app.files_open(&other, false, window, cx)
                        }))
                        .child(icon("FileUploadIcon", 14., t.c("shell-muted")))
                        .child(send),
                );
        } else {
            controls = controls
                .child(inactive(t, browse, "FolderOpenIcon", true))
                .child(inactive(t, send, "FileUploadIcon", false));
        }
        col().w_full().child(setting_row(
            t,
            "host-files",
            self.settings.row_state(),
            false,
            &t.setting("hosts.page.files.name")
                .replace("{{name}}", &host.name),
            Some(
                &t.setting("hosts.page.files.description")
                    .replace("{{name}}", &host.name),
            ),
            crate::ui::test_target(controls, "computer-browse"),
        ))
    }

    pub(crate) fn computer_files_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let dialog = self.live_hosts.files.dialog.as_ref()?;
        if !self.files_current(&dialog.scope) {
            self.files_dismiss(window, cx);
            return None;
        }
        let t = self.theme;
        let dialog = self.live_hosts.files.dialog.as_mut()?;
        if dialog.editor.is_none()
            && let Some(text) = dialog.preview.as_ref().and_then(|p| p.text.clone())
        {
            let editor = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .default_value(text)
                    .indent_with_tab(false)
            });
            let subscription = cx.subscribe(&editor, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify()
                }
            });
            dialog.editor = Some((editor, subscription));
        }
        let title = if dialog.browse {
            t.tr("Files on {{host}}", "{{host}} 的文件")
                .replace("{{host}}", &dialog.name)
        } else {
            format!("{} · {}", t.setting("hosts.page.files.send"), dialog.name)
        };
        let controls = button(t, "files-close", t.tr("Close", "关闭"))
            .size(px(26.))
            .justify_center()
            .rounded(px(7.))
            .hover(|s| s.bg(t.c("shell-hover")))
            .on_click(cx.listener(|app, _, window, cx| {
                app.close_computer_files(window, cx);
            }))
            .child(icon("Cancel01Icon", 16., t.c("shell-muted")));
        let width = f32::from(window.viewport_size().width);
        let height = f32::from(window.viewport_size().height);
        let narrow = width < 768.;
        let browser = dialog.browse;
        let mut body = col()
            .id("computer-files-dialog")
            .role(Role::Dialog)
            .aria_label(title.clone())
            .track_focus(&dialog.focus)
            .w_full()
            .max_w(px(if browser { 1080. } else { 510. }))
            .max_h_full()
            .when(browser, |d| d.h(px((height * 0.82).min(820.))))
            .rounded(px(14.))
            .bg(t.c("popover"))
            .shadow(crate::ui::dialog_shadow(t))
            .p(px(16.))
            .gap(px(12.))
            .text_size(px(t.ui - 1.))
            .text_color(t.c("shell-ink"))
            .child(
                row()
                    .gap(px(8.))
                    .flex_shrink_0()
                    .child(icon(
                        if browser {
                            "FolderOpenIcon"
                        } else {
                            "FileUploadIcon"
                        },
                        16.,
                        t.c("shell-ink"),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(t.ui + 1.))
                            .child(title),
                    )
                    .child(controls),
            );
        if let Some(notice) = dialog.notice {
            body = body.child(
                div()
                    .flex_shrink_0()
                    .text_color(t.c(if notice.error() {
                        "danger"
                    } else {
                        "shell-muted"
                    }))
                    .child(notice.message(t)),
            );
        }
        if let Some(intent) = &dialog.intent {
            body = body.child(confirmation(t, dialog, intent, cx));
        } else if let Some(batch) = &dialog.transfer {
            let progress = batch.progress.as_ref();
            let name = batch
                .items
                .get(batch.cursor)
                .map(Delivery::name)
                .unwrap_or("");
            let text = progress.map_or(t.tr("Starting…", "正在准备…").to_owned(), |p| {
                if p.phase == Phase::Stage {
                    return t.tr("Starting…", "正在准备…").to_owned();
                }
                let bytes = format_bytes_compact(p.bytes);
                p.total.map_or_else(
                    || bytes.clone(),
                    |total| format!("{bytes} / {}", format_bytes_compact(total)),
                )
            });
            let mut bar = col().gap(px(6.)).child(
                row()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().truncate().child(format!(
                        "{}/{} · {name}",
                        batch.cursor + 1,
                        batch.items.len()
                    )))
                    .child(text)
                    .child(ghost_btn(
                        t,
                        "files-cancel-transfer",
                        t.tr("Cancel", "取消"),
                        cx,
                        |app, window, cx| app.files_dismiss(window, cx),
                    )),
            );
            if let Some(p) = progress
                && let Some(total) = p.total.filter(|total| *total > 0)
            {
                bar = bar.child(
                    div()
                        .h(px(4.))
                        .rounded(px(2.))
                        .bg(t.c("shell-hover"))
                        .child(
                            div()
                                .h_full()
                                .rounded(px(2.))
                                .bg(t.c("accent"))
                                .w(relative(p.bytes as f32 / total as f32)),
                        ),
                );
            }
            body = body.child(bar);
        } else if browser {
            if let Some(folder) = &dialog.folder {
                body = body
                    .child(content::toolbar(t, dialog, folder, cx))
                    .child(content::columns(t, dialog, folder, narrow, cx));
            } else if dialog.pending.is_some() {
                body = body.child(
                    div()
                        .text_color(t.c("shell-muted"))
                        .child(t.tr("Loading…", "正在加载…")),
                );
            } else {
                body = body.child(row().child(secondary_btn(
                    t,
                    "files-retry",
                    t.tr("Refresh", "刷新"),
                    Some("RefreshIcon"),
                    cx,
                    |app, _, cx| app.request_computer_files("open", serde_json::json!({}), cx),
                )));
            }
        } else if dialog.picking {
            body = body.child(div().child(t.tr("Choose files…", "请选择文件…")));
        } else {
            body = body.child(row().justify_end().child(secondary_btn(
                t,
                "files-send-again",
                t.setting("hosts.page.files.send"),
                Some("FileUploadIcon"),
                cx,
                |app, _, cx| app.files_pick_uploads(cx),
            )));
        }
        Some(
            div()
                .absolute()
                .inset_0()
                .p(px(16.))
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::black().opacity(if t.dark { 0.44 } else { 0.22 }))
                .child(
                    div()
                        .id("computer-files-scrim")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .on_any_mouse_down(cx.listener(|app, _, window, cx| {
                            app.close_computer_files(window, cx);
                            window.prevent_default();
                            cx.stop_propagation();
                        })),
                )
                .child(body.occlude()),
        )
    }
}

fn confirmation(t: Theme, dialog: &Browser, intent: &Intent, cx: &mut Context<Workbench>) -> Div {
    let name = |index: usize| {
        dialog
            .folder
            .as_ref()
            .and_then(|f| f.entries.get(index))
            .map(|e| e.name.as_str())
            .unwrap_or("")
    };
    let mut panel = col()
        .min_h_0()
        .gap(px(10.))
        .p(px(10.))
        .rounded(px(8.))
        .bg(t.c("shell-hover"));
    let mut danger = false;
    let action = match intent {
        Intent::Delivery(items) => {
            let sending = matches!(items.first(), Some(Delivery::Send(_)));
            let mut lines = col()
                .id("files-delivery-list")
                .max_h(px(158.))
                .overflow_y_scroll()
                .gap(px(6.));
            for item in items {
                lines = lines.child(match item {
                    Delivery::Send(file) => row()
                        .gap(px(8.))
                        .child(div().flex_1().min_w_0().child(file.name.clone()))
                        .child(format_bytes_compact(file.bytes)),
                    Delivery::Save {
                        destination, name, ..
                    } => col()
                        .gap(px(6.))
                        .child(name.clone())
                        .child(destination.display().to_string()),
                });
            }
            if sending {
                let target = dialog
                    .folder
                    .as_ref()
                    .map(|f| f.folder.as_str())
                    .unwrap_or(t.tr("Inbox", "收件箱"));
                panel = panel.child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .child(format!("{} · {target}", dialog.name)),
                );
            }
            panel=panel.child(lines).child(div().text_color(t.c("shell-muted")).child(if sending{
                t.tr("Up to 1 GiB per file. Existing files keep their names. Conflicts are saved under a new name.","每个文件最大 1 GiB。重名文件将另存，原文件保持不变。")
            }else{
                t.tr("Up to 1 GiB. A ZIP may include hidden or private files. Existing files will not be replaced.","最大 1 GiB。压缩包可能包含隐藏或私密文件。不会覆盖已有文件。")
            }));
            if sending {
                t.setting("hosts.page.files.send")
            } else {
                t.tr("Download", "下载")
            }
        }
        Intent::Name { index, input } => {
            panel = panel.child(styled_input(t, input, false, false));
            if index.is_some() {
                t.tr("Rename", "重命名")
            } else {
                t.tr("Create", "创建")
            }
        }
        Intent::Trash(index) => {
            danger = true;
            panel = panel.child(
                div().child(
                    t.tr("Delete “{{name}}”?", "确定要删除“{{name}}”吗？")
                        .replace("{{name}}", name(*index)),
                ),
            );
            t.tr("Move to trash", "移入回收站")
        }
        Intent::Save => {
            let item = dialog.selected.map(name).unwrap_or("");
            panel = panel.child(
                div().child(
                    t.tr(
                        "Save changes to “{{name}}” on this computer?",
                        "要将更改保存到这台电脑的“{{name}}”吗？",
                    )
                    .replace("{{name}}", item),
                ),
            );
            t.tr("Save", "保存")
        }
        Intent::Discard => {
            danger = true;
            panel = panel.child(div().child(t.tr(
                "Discard unsaved edits and close?",
                "放弃未保存的更改并关闭吗？",
            )));
            t.tr("Discard changes", "放弃更改")
        }
    };
    if dialog.pending.is_some() {
        return panel.child(div().child(t.tr("Working…", "处理中…")));
    }
    let submit = if danger {
        danger_btn(t, "files-confirm", action, true, cx, |app, window, cx| {
            app.files_confirm(window, cx)
        })
    } else {
        primary_btn(t, "files-confirm", action, None, cx, |app, window, cx| {
            app.files_confirm(window, cx)
        })
    };
    #[cfg(feature = "visual-tests")]
    let submit = crate::ui::test_target(div(), "files-confirm-action").child(submit);
    panel.child(
        row()
            .justify_end()
            .gap(px(8.))
            .child(ghost_btn(
                t,
                "files-back",
                t.tr("Cancel", "取消"),
                cx,
                |app, window, cx| {
                    app.close_computer_files(window, cx);
                },
            ))
            .child(submit),
    )
}
