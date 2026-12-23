//! The file tab compares the test workspace now. The changes card and the
//! turn inspector show the patches reported when the agent ran.
use std::collections::HashMap;

use gpui::{
    AnyElement, ClipboardItem, Context, Div, FontWeight, SharedString, div, prelude::*, px,
};
use gpui_component::{scroll::ScrollableElement as _, tooltip::Tooltip};

use super::{Turn, button, counts, diff, display_path, visible_files};
use crate::{
    Page, Pane, Workbench,
    host::Request,
    session::FileChange,
    ui::{Theme, col, icon, row},
};

#[derive(Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(crate) enum WorkingDiff {
    Same,
    Binary,
    Large,
    Failed,
    Text { change: FileChange },
}

struct Document {
    reply: Option<usize>,
    path: String,
    token: u32,
    result: Option<WorkingDiff>,
}

#[derive(Default)]
pub(super) struct Comparisons {
    next_token: u32,
    shown: HashMap<usize, Document>,
}

impl Comparisons {
    pub(super) fn changed(&mut self, session: usize, from: usize, prepended: usize) {
        let Some(doc) = self.shown.get_mut(&session) else {
            return;
        };
        let Some(reply) = doc.reply.filter(|i| *i >= from) else {
            return;
        };
        if prepended > 0 {
            doc.reply = Some(reply + prepended);
        } else {
            // A replaced turn at the same index must never inherit the old preview.
            doc.reply = None;
            doc.result = Some(WorkingDiff::Failed);
        }
    }

    fn request(&mut self, session: usize) -> Option<(u32, String)> {
        let doc = self.shown.get_mut(&session)?;
        doc.reply?;
        self.next_token = self.next_token.wrapping_add(1);
        doc.token = self.next_token;
        doc.result = None;
        Some((doc.token, doc.path.clone()))
    }

    fn receive(&mut self, session: usize, token: u32, result: WorkingDiff) {
        if let Some(doc) = self.shown.get_mut(&session)
            && doc.token == token
            && doc.result.is_none()
        {
            doc.result = Some(match result {
                WorkingDiff::Text { change } if change.path != doc.path => WorkingDiff::Failed,
                other => other,
            });
        }
    }

    fn disconnected(&mut self) {
        for doc in self.shown.values_mut() {
            doc.result.get_or_insert(WorkingDiff::Failed);
        }
    }
}

impl Turn {
    pub(super) fn open_working(
        self,
        app: &mut Workbench,
        window: &mut gpui::Window,
        cx: &mut Context<Workbench>,
    ) {
        self.focus_if_eligible(app, window, cx);
        let Some((path, first_line)) = self.files(app).and_then(|files| {
            visible_files(files, false)
                .first()
                .map(|file| (file.path.clone(), diff::first_changed_line(&file.preview)))
        }) else {
            app.notice(
                app.theme.tr(
                    "This turn no longer has changes to review.",
                    "该轮已没有可查看的改动。",
                ),
                cx,
            );
            return;
        };
        self.open_working_path(&path, first_line, app, window, cx);
    }

    pub(super) fn open_working_file(
        self,
        path: &str,
        first_line: Option<u32>,
        app: &mut Workbench,
        window: &mut gpui::Window,
        cx: &mut Context<Workbench>,
    ) {
        self.focus_if_eligible(app, window, cx);
        if !self
            .files(app)
            .is_some_and(|files| files.iter().any(|file| file.path == path))
        {
            app.notice(
                app.theme.tr(
                    "This turn no longer has changes to review.",
                    "该轮已没有可查看的改动。",
                ),
                cx,
            );
            return;
        }
        self.open_working_path(path, first_line, app, window, cx);
    }

    pub(super) fn open_live_git_file(
        self,
        path: &str,
        app: &mut Workbench,
        window: &mut gpui::Window,
        cx: &mut Context<Workbench>,
    ) {
        if app.live.is_none() {
            return;
        }
        self.focus_if_eligible(app, window, cx);
        if !self
            .files(app)
            .is_some_and(|files| files.iter().any(|file| file.path == path))
        {
            app.notice(
                app.theme.tr(
                    "This turn no longer has changes to review.",
                    "该轮已没有可查看的改动。",
                ),
                cx,
            );
            return;
        }
        app.open_live_git_diff(self.0, path, window, cx);
    }

    pub(super) fn open_live_git_commit(
        self,
        app: &mut Workbench,
        window: &mut gpui::Window,
        cx: &mut Context<Workbench>,
    ) {
        if app.live.is_none() {
            return;
        }
        self.focus_if_eligible(app, window, cx);
        let Some(paths) = self.files(app).map(|files| {
            files
                .iter()
                .map(|file| file.path.clone())
                .collect::<Vec<_>>()
        }) else {
            app.notice(
                app.theme.tr(
                    "This turn no longer has changes to review.",
                    "该轮已没有可查看的改动。",
                ),
                cx,
            );
            return;
        };
        app.open_live_git_commit_for_files(self.0, &paths, window, cx);
    }

    fn open_working_path(
        self,
        path: &str,
        first_line: Option<u32>,
        app: &mut Workbench,
        window: &mut gpui::Window,
        cx: &mut Context<Workbench>,
    ) {
        if app.live.is_some() {
            if let Some(line) = first_line {
                app.open_live_file_at_line(path, line, true, window, cx);
            } else {
                app.open_live_file(path, true, cx);
            }
            return;
        }
        app.thread.changes.comparisons.shown.insert(
            self.0,
            Document {
                reply: Some(self.1),
                path: path.to_owned(),
                token: 0,
                result: None,
            },
        );
        app.show_pane(Some(Pane::Diff), cx);
    }
}

impl Workbench {
    fn working_document(&self) -> Option<&Document> {
        self.thread.changes.comparisons.shown.get(&self.active)
    }

    pub(crate) fn working_title(&self) -> Option<&str> {
        self.working_document()?
            .path
            .rsplit(['/', '\\'])
            .next()
            .filter(|name| !name.is_empty())
    }

    pub(crate) fn clear_working_diff(&mut self) {
        self.thread.changes.comparisons.shown.remove(&self.active);
    }

    pub(crate) fn working_diff_disconnected(&mut self) {
        self.thread.changes.comparisons.disconnected();
    }

    pub(crate) fn receive_working_diff(&mut self, id: usize, token: u32, result: WorkingDiff) {
        self.thread.changes.comparisons.receive(id, token, result);
    }

    /// Reopen the file when returning to its tab, including from another session.
    pub(crate) fn sync_working_diff(&mut self, cx: &mut Context<Self>) {
        if self.pane != Some(Pane::Diff) || self.page != Page::Chat {
            return;
        }
        let Some((token, path)) = self.thread.changes.comparisons.request(self.active) else {
            return;
        };
        if !self.send_host(Request::WorkingDiff { token, path }, cx) {
            self.receive_working_diff(self.active, token, WorkingDiff::Failed);
        }
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn working_diff_same(&self, id: usize, reply: usize) -> bool {
        self.active == id
            && self.pane == Some(Pane::Diff)
            && self.working_document().is_some_and(|doc| {
                doc.reply == Some(reply) && doc.result == Some(WorkingDiff::Same)
            })
    }

    pub(crate) fn render_working_diff(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let root = col()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .bg(t.c("bg-surface"))
            .text_color(t.c("text-primary"))
            .text_size(px(t.ui))
            .line_height(px(t.ui + 5.));
        let Some(doc) = self.working_document() else {
            return root
                .child(notice(&WorkingDiff::Failed, t))
                .into_any_element();
        };
        let owner = self.active;
        let token = doc.token;
        let tip = t.tr("Copy path", "复制路径");
        let path = display_path(&doc.path);
        let copy = button("working-copy", tip.into(), t)
            .min_w_0()
            .h(px(24.))
            .px(px(6.))
            .overflow_hidden()
            .text_color(t.c("text-tertiary"))
            .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
            .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
            .on_click(cx.listener(move |app, _, _, cx| {
                if owner == app.active
                    && app.pane == Some(Pane::Diff)
                    && let Some(doc) = app.working_document().filter(|d| d.token == token)
                {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        display_path(&doc.path).to_string(),
                    ));
                    app.notice(app.theme.tr("Path copied", "已复制路径"), cx);
                }
            }))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_family(gpui_component::Theme::global(cx).mono_font_family.clone())
                    .text_size(px(t.ui - 1.5))
                    .child(path),
            );
        let mut header = row()
            .w_full()
            .flex_none()
            .h(px(32.))
            .pl(px(10.))
            .pr(px(6.))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .gap(px(5.))
            .child(copy)
            .child(div().flex_1());
        if let Some(WorkingDiff::Text { change }) = &doc.result {
            header = header.child(counts(change.additions, change.deletions, t));
        }
        if doc.reply.is_some() {
            let label = t.tr("Turn changes", "本轮改动");
            header = header.child(
                button("working-turn", SharedString::from(label), t)
                    .flex_none()
                    .size(px(24.))
                    .justify_center()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
                    .on_click(cx.listener(move |app, _, _, cx| {
                        if app.active == owner
                            && app.pane == Some(Pane::Diff)
                            && let Some(reply) = app
                                .working_document()
                                .filter(|d| d.token == token)
                                .and_then(|d| d.reply)
                        {
                            Turn(owner, reply).open_review(app, cx);
                        }
                    }))
                    .child(icon("File01Icon", 15., t.c("text-tertiary"))),
            );
        }
        let body = match doc.result.as_ref() {
            None => col()
                .p(px(16.))
                .gap(px(10.))
                .children([0.44, 0.65, 0.75, 0.48, 0.68, 0.37].map(|w| {
                    div()
                        .h(px(9.))
                        .w(gpui::relative(w))
                        .rounded(px(3.))
                        .bg(t.c("border-subtle"))
                }))
                .into_any_element(),
            Some(WorkingDiff::Text { change }) if !change.preview.is_empty() => div()
                .id(("working-file", token as usize))
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scrollbar()
                .child(diff::preview(change, diff::Surface::Panel, t, cx))
                .into_any_element(),
            Some(status) => notice(status, t).into_any_element(),
        };
        root.child(header).child(body).into_any_element()
    }
}

fn notice(result: &WorkingDiff, t: Theme) -> Div {
    let (title, detail) = match result {
        WorkingDiff::Same => (
            t.tr("No changes to show", "没有可显示的更改"),
            t.tr(
                "Both sides of this file are the same now.",
                "此文件两侧的内容现在相同。",
            ),
        ),
        WorkingDiff::Text { .. } => (
            t.tr("Empty file", "空文件"),
            t.tr(
                "This file has no lines to display.",
                "此文件没有可显示的行。",
            ),
        ),
        WorkingDiff::Binary => (
            t.tr("Binary file", "二进制文件"),
            t.tr(
                "A binary file's change is not shown.",
                "不显示二进制文件的更改。",
            ),
        ),
        WorkingDiff::Large => (
            t.tr("Too large to compare", "文件太大，无法比较"),
            t.tr(
                "One side of this change is over 1 MB.",
                "此更改有一侧超过 1 MB。",
            ),
        ),
        WorkingDiff::Failed => (
            t.tr("Couldn't show this change", "无法显示此更改"),
            t.tr(
                "The file or its comparison is unavailable in this test session.",
                "此测试会话无法读取该文件或对比结果。",
            ),
        ),
    };
    col()
        .flex_1()
        .min_h_0()
        .items_center()
        .justify_center()
        .text_center()
        .gap(px(4.))
        .p(px(24.))
        .child(row().h(px(24.)).mb(px(8.)).child(icon(
            "FileNotFoundIcon",
            20.,
            t.c("text-disabled"),
        )))
        .child(div().font_weight(FontWeight::MEDIUM).child(title))
        .child(
            div()
                .max_w(px(280.))
                .text_color(t.c("text-tertiary"))
                .line_height(px(19.))
                .text_size(px(t.ui - 0.5))
                .child(detail),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Comparisons {
        let mut diffs = Comparisons::default();
        for session in 0..2 {
            diffs.shown.insert(
                session,
                Document {
                    reply: Some(5),
                    path: "src/clock.ts".into(),
                    token: 0,
                    result: None,
                },
            );
        }
        diffs
    }

    #[test]
    fn only_matching_in_flight_request_can_set_file_contents() {
        let mut diffs = sample();
        let (first, _) = diffs.request(0).unwrap();
        let (other, _) = diffs.request(1).unwrap();
        let (current, path) = diffs.request(0).unwrap();
        assert_eq!(path, "src/clock.ts");
        diffs.receive(0, first, WorkingDiff::Large);
        diffs.receive(0, other, WorkingDiff::Same);
        assert_eq!(diffs.shown[&0].result, None);
        diffs.receive(0, current, WorkingDiff::Binary);
        diffs.receive(0, current, WorkingDiff::Same);
        diffs.disconnected();
        assert_eq!(diffs.shown[&0].result, Some(WorkingDiff::Binary));
        assert_eq!(diffs.shown[&1].result, Some(WorkingDiff::Failed));
        diffs.shown.remove(&0);
        diffs.receive(0, current, WorkingDiff::Same);
        assert!(!diffs.shown.contains_key(&0));
    }

    #[test]
    fn prepending_keeps_the_turn_but_tail_replacement_invalidates_it() {
        let mut diffs = sample();
        let (token, _) = diffs.request(0).unwrap();
        diffs.changed(0, 6, 0);
        diffs.changed(0, 0, 30);
        assert_eq!(diffs.shown[&0].reply, Some(35));
        assert_eq!(diffs.shown[&1].reply, Some(5));
        diffs.receive(0, token, WorkingDiff::Same);
        assert_eq!(diffs.shown[&0].result, Some(WorkingDiff::Same));
        let (token, _) = diffs.request(0).unwrap();
        diffs.changed(0, 35, 0);
        diffs.receive(0, token, WorkingDiff::Binary);
        assert_eq!(diffs.shown[&0].result, Some(WorkingDiff::Failed));
        assert!(diffs.request(0).is_none());
    }

    #[test]
    fn the_right_token_cannot_show_an_unrelated_file() {
        let mut diffs = sample();
        let change: WorkingDiff = serde_json::from_value(serde_json::json!({
            "kind": "text", "change": {
                "path": "src/clock.ts", "created": true, "additions": 1, "deletions": 0,
                "preview": "@@ -0,0 +1,1 @@\n+ clock"
            }
        }))
        .unwrap();
        let (token, _) = diffs.request(0).unwrap();
        diffs.receive(0, token, change);
        let result = diffs.shown.get_mut(&0).unwrap().result.take().unwrap();
        assert!(matches!(result, WorkingDiff::Text { .. }));
        diffs.shown.get_mut(&1).unwrap().path = "other".into();
        let (token, _) = diffs.request(1).unwrap();
        diffs.receive(1, token, result);
        assert_eq!(diffs.shown[&1].result, Some(WorkingDiff::Failed));
    }
}
