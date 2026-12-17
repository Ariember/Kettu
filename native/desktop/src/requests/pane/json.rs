//! One line index per mounted response. Only visible JSON rows are shaped,
//! including soft wraps. The clipboard receives the same redacted text.
use std::{ops::Range, rc::Rc, time::Duration};

use crate::{
    Page, Pane, Workbench,
    requests::Raw,
    ui::{Theme, col, icon, row, test_target},
};
use gpui::{
    AnyElement, App, ClipboardItem, Context, Entity, IntoElement, KeyDownEvent, ListAlignment,
    ListOffset, ListState, RenderOnce, Role, SharedString, Task, WeakEntity, Window, div, list,
    prelude::*, px,
};
use gpui_component::{scroll::Scrollbar, tooltip::Tooltip};

pub(super) fn block(app: &Workbench, cx: &mut Context<Workbench>) -> AnyElement {
    let t = app.theme;
    let token = app.requests.raw_token;
    match &app.requests.raw {
        Raw::Loading | Raw::WaitingForPage => div()
            .id("request-raw-loading")
            .aria_label(t.tr("Reading…", "正在读取…"))
            .h(px(120.))
            .rounded(px(12.))
            .bg(t.c("bg-subtle"))
            .into_any_element(),
        Raw::Failed => {
            let retry = t.tr("Retry", "重试");
            row()
                .gap(px(6.))
                .px(px(9.))
                .py(px(7.))
                .rounded(px(5.))
                .bg(t.c("danger-tint"))
                .text_color(t.c("danger"))
                .child(icon("Alert02Icon", 13., t.c("danger")))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child(t.tr("Couldn’t load the JSON records.", "读不到 JSON 记录。")),
                )
                .child(
                    test_target(row(), "request-raw-retry")
                        .id("request-raw-retry")
                        .role(Role::Button)
                        .aria_label(retry)
                        .focusable()
                        .tab_stop(true)
                        .flex_none()
                        .cursor_pointer()
                        .h(px(26.))
                        .px(px(7.))
                        .rounded(px(5.))
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .active(|s| s.bg(t.c("bg-selected")))
                        .focus_visible(|s| s.shadow(super::inset(t.c("focus-ring-color"))))
                        .on_click(cx.listener(move |app, _, _, cx| {
                            if app.requests.raw_token == token
                                && matches!(app.requests.raw, Raw::Failed)
                            {
                                app.reload_raw(cx);
                            }
                        }))
                        .child(retry),
                )
                .into_any_element()
        }
        Raw::Ready { text, omitted } => Json {
            text: text.clone(),
            omitted: *omitted,
            token,
            app: cx.weak_entity(),
            theme: t,
            font: app.settings.code_family(),
            size: app.settings.code_px() + 0.5,
        }
        .into_any_element(),
    }
}

#[derive(IntoElement)]
struct Json {
    text: SharedString,
    omitted: usize,
    token: u32,
    app: WeakEntity<Workbench>,
    theme: Theme,
    font: &'static str,
    size: f32,
}

struct Document {
    lines: Rc<Vec<Range<usize>>>,
    list: ListState,
    copied: Option<Task<()>>,
}

fn line_ranges(text: &str) -> Vec<Range<usize>> {
    let mut start = 0;
    text.split_inclusive('\n')
        .map(|line| {
            let end = start + line.trim_end_matches(['\r', '\n']).len();
            let range = start..end;
            start += line.len();
            range
        })
        .collect()
}

impl Document {
    fn new(text: &str, line_height: f32) -> Self {
        let lines = Rc::new(line_ranges(text));
        let list = ListState::new(lines.len(), ListAlignment::Top, px(96.))
            .with_uniform_item_height(px(line_height));
        Self {
            lines,
            list,
            copied: None,
        }
    }

    fn copied(&mut self, cx: &mut Context<Self>) {
        self.copied = Some(cx.spawn(async move |doc, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            let _ = doc.update(cx, |doc, cx| {
                doc.copied = None;
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Json {
    fn copy_button(&self, doc: Entity<Document>, copied: bool) -> impl IntoElement {
        let t = self.theme;
        let token = self.token;
        let app = self.app.clone();
        let label = if copied {
            t.tr("Copied", "已复制")
        } else {
            t.tr("Copy JSON", "复制 JSON")
        };
        test_target(row(), "request-raw-copy")
            .id("request-raw-copy")
            .role(Role::Button)
            .aria_label(label)
            .focusable()
            .tab_stop(true)
            .flex_none()
            .size(px(26.))
            .justify_center()
            .rounded(px(6.))
            .cursor_pointer()
            .hover(|s| s.bg(t.c("bg-hover")))
            .active(|s| s.bg(t.c("bg-selected")))
            .focus_visible(|s| s.shadow(super::inset(t.c("focus-ring-color"))))
            .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let Ok(Some(text)) = app.read_with(cx, |app, _| {
                    if app.page != Page::Chat || app.pane != Some(Pane::Requests) {
                        return None;
                    }
                    app.requests.copy_text(app.active, token)
                }) else {
                    return;
                };
                cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
                doc.update(cx, Document::copied);
            })
            .child(icon(
                if copied { "Tick02Icon" } else { "Copy01Icon" },
                13.,
                if copied {
                    t.c("success")
                } else {
                    t.c("text-tertiary")
                },
            ))
    }
}

impl RenderOnce for Json {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = self.theme;
        let line_height = self.size * 1.7;
        let key = (u64::from(self.token) << 32) | u64::from(self.size.to_bits());
        let document = window.use_keyed_state(("request-json", key), cx, |_, _| {
            Document::new(&self.text, line_height)
        });
        let state = document.read(cx);
        let lines = state.lines.clone();
        let scroll = state.list.clone();
        let copy = self.copy_button(document.clone(), state.copied.is_some());
        let heading = row()
            .min_h(px(32.))
            .gap(px(8.))
            .pl(px(14.))
            .pr(px(8.))
            .text_size(px(t.ui - 2.))
            .line_height(px(16.))
            .child(div().flex_none().font_family(self.font).child("json"))
            .child(div().flex_1().min_w_0().child(t.tr(
                "Message bodies and identifiers hidden",
                "已隐藏正文和标识符",
            )))
            .child(copy);
        let mut frame = col()
            .min_w_0()
            .w_full()
            .rounded(px(9.6))
            .overflow_hidden()
            .bg(t.c("bg-code-block"))
            .border(px(0.5))
            .border_color(t.c("code-block-border"))
            .child(test_target(col(), "request-raw").child(heading));
        if self.omitted > 0 {
            let n = self.omitted;
            let text = if t.zh {
                format!("另有 {n} 条记录未展示")
            } else if n == 1 {
                "1 record omitted".into()
            } else {
                format!("{n} records omitted")
            };
            frame = frame.child(div().px(px(14.)).pb(px(6.)).child(text));
        }

        // The original 14px inset and 18px line-number column can share their
        // space as the virtual list reaches four-digit line numbers.
        let gutter = (lines.len().to_string().len() as f32 * self.size * 0.6 + 2.).max(32.);
        let height = (line_height * lines.len() as f32).min(336.);
        let text = self.text.clone();
        let code = list(scroll.clone(), move |ix, _, _| {
            let Some(range) = lines.get(ix) else {
                return div().into_any_element();
            };
            row()
                .w_full()
                .min_w_0()
                .items_start()
                .pr(px(14.))
                .gap(px(14.))
                .min_h(px(line_height))
                .child(
                    div()
                        .w(px(gutter))
                        .flex_none()
                        .text_right()
                        .text_color(t.c("syntax-comment").opacity(0.72))
                        .child((ix + 1).to_string()),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child(text[range.clone()].to_owned()),
                )
                .into_any_element()
        })
        .size_full();

        let keys = scroll.clone();
        let wheel = scroll.clone();
        let before = scroll.logical_scroll_top();
        frame.child(
            div()
                .relative()
                .min_w_0()
                .w_full()
                .h(px(height + 13.))
                .pt(px(2.))
                .pb(px(11.))
                .font_family(self.font)
                .text_size(px(self.size))
                .line_height(px(line_height))
                .text_color(t.c("text-primary"))
                .id("request-raw-lines")
                .aria_label(t.tr("Redacted JSON", "已脱敏的 JSON"))
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.shadow(super::inset(t.c("focus-ring-color"))))
                // Let the outer pane scroll once the code reaches either end.
                .on_scroll(move |_, _, cx| {
                    if before != wheel.logical_scroll_top() {
                        cx.stop_propagation();
                    }
                })
                .on_key_down(move |event: &KeyDownEvent, window, cx| {
                    let stroke = &event.keystroke;
                    if stroke.is_ime_in_progress() || stroke.modifiers != Default::default() {
                        return;
                    }
                    match stroke.key.as_str() {
                        "up" => keys.scroll_by(px(-line_height)),
                        "down" => keys.scroll_by(px(line_height)),
                        "pageup" => keys.scroll_by(px(-height)),
                        "pagedown" => keys.scroll_by(px(height)),
                        "home" => keys.scroll_to(ListOffset::default()),
                        "end" => keys.scroll_to_end(),
                        _ => return,
                    }
                    cx.stop_propagation();
                    window.prevent_default();
                    window.refresh();
                })
                .child(code)
                .child(
                    div().absolute().inset_0().child(
                        Scrollbar::vertical(&scroll)
                            .id("request-raw-scrollbar")
                            .viewport_from_layout(),
                    ),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexed_rows_keep_indentation_blank_lines_and_utf8_boundaries() {
        let text = "[\r\n  \"记录\",\r\n\n  \"🙂\"\n]\n";
        let rows: Vec<_> = line_ranges(text).into_iter().map(|r| &text[r]).collect();
        assert_eq!(rows, ["[", "  \"记录\",", "", "  \"🙂\"", "]"]);
    }

    #[test]
    fn a_large_outline_can_jump_to_the_last_row_without_reparsing() {
        let text = format!("[\n{}  null\n]", "  null,\n".repeat(10_000));
        let rows = line_ranges(&text);
        assert_eq!(rows.len(), 10_003);
        assert_eq!(&text[rows[10_001].clone()], "  null");
        assert_eq!(&text[rows[10_002].clone()], "]");
    }
}
