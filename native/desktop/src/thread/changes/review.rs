//! The Git pane can inspect the adapter's changes for one reply. Keep only
//! presentation state here. The thread owns and invalidates the file contents.
use std::collections::HashSet;

use gpui::{
    AnyElement, ClipboardItem, Context, Div, FontWeight, KeyDownEvent, MouseButton, SharedString,
    div, prelude::*, px,
};
use gpui_component::{scroll::ScrollableElement as _, tooltip::Tooltip};

use super::{
    Changes, RowView, Turn, button, counts, diff, display_path, file_icon, icon_button, preview,
    summary, visible_files,
};
use crate::{
    Message, Page, Pane, Workbench,
    session::FileChange,
    ui::{Theme, col, icon, row},
};

pub(super) struct Review {
    reply: usize,
    selected: String,
    expanded: HashSet<String>,
}

impl Review {
    fn new(reply: usize, files: &[FileChange]) -> Option<Self> {
        let first = visible_files(files, false).first()?.path.clone();
        Some(Self {
            reply,
            selected: first.clone(),
            expanded: HashSet::from([first]),
        })
    }

    fn toggle(&mut self, path: &str) {
        if !self.expanded.remove(path) {
            self.expanded.insert(path.to_owned());
            self.selected = path.to_owned();
        }
    }

    fn toggle_all(&mut self, files: &[FileChange]) {
        if files.iter().all(|file| self.expanded.contains(&file.path)) {
            self.expanded.clear();
        } else {
            self.expanded = files.iter().map(|f| f.path.clone()).collect();
        }
    }
}

impl Changes {
    pub(super) fn review_changed(&mut self, session_ix: usize, from: usize, prepended: usize) {
        if let Some(review) = self.reviews.get_mut(&session_ix)
            && review.reply >= from
        {
            // Only a verified prepend preserves suffix identity. A replacement
            // at even the same index may refer to a completely different turn.
            if prepended > 0 {
                review.reply += prepended;
            } else {
                self.reviews.remove(&session_ix);
            }
        }
    }
}

fn reply_is_final(messages: &[Message], reply: usize, running: bool, waiting: bool) -> bool {
    super::super::assistant_closes_turn(messages, reply, running, waiting)
}

impl Turn {
    pub(super) fn focus_if_eligible(
        self,
        app: &mut Workbench,
        window: &mut gpui::Window,
        cx: &mut Context<Workbench>,
    ) {
        if app.page != Page::Chat
            || app.overlay.is_some()
            || app.host.is_none()
            || (app.active != self.0 && !app.split.contains(self.0))
        {
            return;
        }
        if !app.sessions.get(self.0).is_some_and(|s| {
            !s.archived && reply_is_final(&s.messages, self.1, s.running, s.waiting)
        }) {
            return;
        }
        app.focus_split(self.0, window, cx);
    }

    fn valid(self, app: &Workbench) -> bool {
        app.active == self.0
            && app.page == Page::Chat
            && app.host.is_some()
            && app.sessions.get(self.0).is_some_and(|s| {
                !s.archived && reply_is_final(&s.messages, self.1, s.running, s.waiting)
            })
    }

    pub(super) fn files(self, app: &Workbench) -> Option<&[FileChange]> {
        if !self.valid(app) {
            return None;
        }
        let files = app
            .thread
            .sessions
            .get(self.0)?
            .changes_by_reply
            .get(&self.1)?;
        (!files.is_empty()).then_some(files)
    }

    pub(super) fn open_review(self, app: &mut Workbench, cx: &mut Context<Workbench>) {
        let Some(review) = self.files(app).and_then(|files| Review::new(self.1, files)) else {
            app.notice(
                app.theme.tr(
                    "This turn no longer has changes to review.",
                    "该轮已没有可查看的改动。",
                ),
                cx,
            );
            return;
        };
        app.thread.changes.reviews.insert(self.0, review);
        app.show_pane(Some(Pane::Git), cx);
    }

    fn is_current(self, app: &Workbench) -> bool {
        app.pane == Some(Pane::Git)
            && app
                .thread
                .changes
                .reviews
                .get(&self.0)
                .is_some_and(|v| v.reply == self.1)
            && self.valid(app)
    }

    fn copy_path(self, path: &str, app: &mut Workbench, cx: &mut Context<Workbench>) {
        if self.is_current(app)
            && self
                .files(app)
                .is_some_and(|files| files.iter().any(|f| f.path == path))
        {
            cx.write_to_clipboard(ClipboardItem::new_string(display_path(path).to_string()));
            app.notice(app.theme.tr("Path copied", "已复制路径"), cx);
        }
    }
}

impl Workbench {
    fn reviewed_files(&self) -> Option<(&Review, &[FileChange])> {
        let review = self.thread.changes.reviews.get(&self.active)?;
        Some((review, Turn(self.active, review.reply).files(self)?))
    }

    pub(crate) fn turn_review_title(&self) -> Option<&str> {
        let (review, files) = self.reviewed_files()?;
        let file = files
            .iter()
            .find(|f| f.path == review.selected)
            .or_else(|| files.first())?;
        file.path
            .rsplit(['/', '\\'])
            .next()
            .filter(|s| !s.is_empty())
    }

    pub(crate) fn close_turn_review(&mut self, cx: &mut Context<Self>) {
        self.thread.changes.reviews.remove(&self.active);
        cx.notify();
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn turn_review_state(&self) -> Option<(usize, usize, usize, usize)> {
        if self.pane != Some(Pane::Git) {
            return None;
        }
        let (review, files) = self.reviewed_files()?;
        let n = files
            .iter()
            .filter(|f| review.expanded.contains(&f.path))
            .count();
        Some((self.active, review.reply, files.len(), n))
    }

    pub(crate) fn render_turn_review(
        &mut self,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let reply = self.thread.changes.reviews.get(&self.active)?.reply;
        let turn = Turn(self.active, reply);
        if !turn.is_current(self) {
            return None;
        }
        // Paging may complete a previously partial turn while its reply is
        // outside the virtualized thread. Populate the same cache as the card.
        let end = super::super::turn_changes_end(&self.sessions[self.active].messages, reply);
        let before = &self.sessions[self.active].messages[..end];
        self.thread
            .sessions
            .get_mut(self.active)?
            .changes_by_reply
            .entry(reply)
            .or_insert_with(|| crate::thread::turn_changes(before));
        let live = self.live.is_some();
        let (review, files) = self.reviewed_files()?;
        let t = self.theme;
        let view = RowView {
            width,
            live,
            theme: t,
        };
        let mut rows = col().w_full().min_w_0().p(px(8.)).gap(px(2.));
        for (index, file) in visible_files(files, true).into_iter().enumerate() {
            rows = rows.child(turn.review_row(
                file,
                index,
                review.expanded.contains(&file.path),
                view,
                cx,
            ));
        }
        Some(
            col()
                .id(SharedString::from(format!(
                    "turn-review-{}-{reply}",
                    self.active
                )))
                .size_full()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .text_color(t.c("text-primary"))
                .text_size(px(t.ui))
                .line_height(px(t.ui + 5.))
                .bg(t.c("bg-app"))
                .child(turn.review_header(files, review, t, cx))
                .child(
                    div()
                        .id("review-scroll")
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .overflow_y_scrollbar()
                        .child(rows),
                )
                .into_any_element(),
        )
    }
}

impl Turn {
    fn review_header(
        self,
        files: &[FileChange],
        review: &Review,
        t: Theme,
        cx: &mut Context<Workbench>,
    ) -> Div {
        let (summary, added, removed) = summary(files, t);
        let back = t.tr("Back to Git", "返回 Git");
        let all = files.iter().all(|f| review.expanded.contains(&f.path));
        let toggle = if all {
            t.tr("Collapse all", "全部收起")
        } else {
            t.tr("Expand all", "全部展开")
        };
        let top = row()
            .w_full()
            .min_h(px(34.))
            .gap(px(8.))
            .child(
                button("turn-review-back", back.into(), t)
                    .h(px(24.))
                    .px(px(5.))
                    .gap(px(3.))
                    .text_color(t.c("text-secondary"))
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .tooltip(move |window, cx| Tooltip::new(back).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if self.is_current(this) {
                            this.close_turn_review(cx);
                        }
                    }))
                    .child(icon("ArrowLeft01Icon", 14., t.c("text-secondary")))
                    .child("Git"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(t.tr("Turn changes", "本轮改动")),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Read only", "只读")),
            );
        let strip = row()
            .w_full()
            .flex_wrap()
            .min_h(px(30.))
            .gap(px(6.))
            .text_size(px(t.ui - 1.))
            .child(div().pl(px(5.)).child(summary))
            .child(counts(added, removed, t))
            .child(
                button("turn-review-all", toggle.into(), t)
                    .ml_auto()
                    .h(px(24.))
                    .px(px(6.))
                    .text_color(t.c("text-secondary"))
                    .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if self.is_current(this)
                            && let Some(ui) = this.thread.changes.reviews.get_mut(&self.0)
                            && let Some(files) =
                                this.thread.sessions[self.0].changes_by_reply.get(&self.1)
                        {
                            ui.toggle_all(files);
                            cx.notify();
                        }
                    }))
                    .child(toggle),
            );
        col()
            .w_full()
            .flex_none()
            .px(px(8.))
            .pb(px(4.))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(top)
            .child(strip)
    }

    fn review_row(
        self,
        file: &FileChange,
        index: usize,
        expanded: bool,
        view: RowView,
        cx: &mut Context<Workbench>,
    ) -> impl IntoElement + use<> {
        let RowView {
            width,
            live,
            theme: t,
        } = view;
        let path: SharedString = file.path.clone().into();
        let shown = display_path(&file.path);
        let (folder, name) = shown.rsplit_once(['/', '\\']).unwrap_or(("", &shown));
        let first_line = diff::first_changed_line(&file.preview);
        let row_id = if index == 0 {
            "turn-review-file"
        } else {
            "turn-review-next-file"
        };
        let copy_id = if index == 0 {
            "turn-review-copy"
        } else {
            "turn-review-next-copy"
        };
        let tip = shown.clone();
        let toggle_path = path.clone();
        let key_path = path.clone();
        let open_path = path.clone();
        let git_path = path.clone();
        let open_label: SharedString = if t.zh {
            format!("打开 {name}")
        } else {
            format!("Open {name}")
        }
        .into();
        let git_label: SharedString = if t.zh {
            format!("在 Git 中对比 {name}")
        } else {
            format!("Compare {name} in Git")
        }
        .into();
        let entry = button(row_id, shown.clone(), t)
            .aria_expanded(expanded)
            .h(px(32.))
            .min_w_0()
            .flex_1()
            .px(px(4.))
            .gap(px(6.))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                if self.is_current(this)
                    && let Some(ui) = this.thread.changes.reviews.get_mut(&self.0)
                {
                    ui.toggle(&toggle_path);
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                if crate::keys::matches_binding(&ev.keystroke, "Mod+C")
                    && !ev.keystroke.is_ime_in_progress()
                    && this.overlay.is_none()
                    && !this.composer.editor_focused(window, cx)
                    && !this.thread.selection.borrow().has_selection()
                    && this
                        .thread
                        .changes
                        .reviews
                        .get(&self.0)
                        .is_some_and(|view| view.expanded.contains(key_path.as_ref()))
                {
                    cx.stop_propagation();
                    self.copy_path(&key_path, this, cx);
                }
            }))
            .child(crate::ui::chevron(
                ("turn-review-chev", index),
                expanded,
                12.,
                t.c("text-tertiary"),
                t,
            ))
            .child(file_icon(&file.path, t))
            .child(div().min_w_0().truncate().child(name.to_owned()))
            .when(width >= 360. && !folder.is_empty(), |d| {
                d.child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("text-tertiary"))
                        .child(folder.to_owned()),
                )
            })
            .child(
                div()
                    .ml_auto()
                    .flex_none()
                    .text_size(px(t.ui - 1.))
                    .child(counts(file.additions, file.deletions, t)),
            );
        let label = t.tr("Copy path", "复制路径");
        let copy = button(copy_id, label.into(), t)
            .size(px(26.))
            .flex_none()
            .justify_center()
            .hover(|s| s.bg(t.c("bg-hover")))
            .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                self.copy_path(&path, this, cx);
            }))
            .child(icon("Copy01Icon", 14., t.c("text-secondary")));
        col()
            .id(("review-row", index))
            .w_full()
            .min_w_0()
            .flex_none()
            .rounded(px(10.))
            .when(expanded, |d| {
                d.my(px(4.))
                    .bg(t.c("thread-card"))
                    .shadow(crate::ui::elevated_card_shadow(t, t.c("border-subtle")))
            })
            .when(!expanded, |d| d.hover(|s| s.bg(t.c("bg-hover"))))
            .child(
                row()
                    .w_full()
                    .min_w_0()
                    .px(px(3.))
                    .gap(px(2.))
                    .child(entry)
                    .when(live, |d| {
                        let open_tip = open_label.clone();
                        let git_tip = git_label.clone();
                        d.child(
                            icon_button(("turn-review-open", index), open_label, t)
                                .size(px(26.))
                                .flex_none()
                                .justify_center()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .tooltip(move |window, cx| {
                                    Tooltip::new(open_tip.clone()).build(window, cx)
                                })
                                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    self.open_working_file(
                                        &open_path, first_line, this, window, cx,
                                    );
                                }))
                                .child(icon("FolderOpenIcon", 14., t.c("text-secondary"))),
                        )
                        .child(
                            icon_button(("turn-review-git", index), git_label, t)
                                .size(px(26.))
                                .flex_none()
                                .justify_center()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .tooltip(move |window, cx| {
                                    Tooltip::new(git_tip.clone()).build(window, cx)
                                })
                                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    self.open_live_git_file(&git_path, this, window, cx);
                                }))
                                .child(icon("GitBranchIcon", 14., t.c("text-secondary"))),
                        )
                    })
                    .child(copy),
            )
            .child(crate::ui::disclosure_enter(
                ("turn-review-preview", index),
                expanded,
                t,
                expanded
                    .then(|| preview(file, super::diff::Surface::Panel, t, cx).into_any_element()),
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, additions: usize) -> FileChange {
        FileChange {
            path: path.to_owned(),
            additions,
            deletions: 1,
            created: false,
            preview: String::new(),
        }
    }

    #[test]
    fn review_opens_the_leading_file_and_toggles_independent_paths() {
        let files = [
            file("src/a.ts", 1),
            file("src/b.ts", 4),
            file("lib/b.ts", 4),
        ];
        let mut view = Review::new(6, &files).unwrap();
        assert_eq!(view.selected, "src/b.ts");
        assert!(view.expanded.contains("src/b.ts"));
        view.toggle("lib/b.ts");
        assert_eq!(view.selected, "lib/b.ts");
        assert_eq!(view.expanded.len(), 2);
        view.toggle("src/b.ts");
        assert!(view.expanded.contains("lib/b.ts"));
        view.toggle_all(&files);
        assert_eq!(view.expanded.len(), 3);
        view.toggle_all(&files);
        assert!(view.expanded.is_empty());
        assert!(Review::new(6, &[]).is_none());
    }

    #[test]
    fn verified_history_moves_the_review_but_an_overwritten_reply_drops_it() {
        let mut state = Changes::default();
        for id in [2, 3] {
            let view = Review::new(7, &[file(&format!("{id}/file.ts"), 5)]).unwrap();
            state.reviews.insert(id, view);
        }
        state.changed(2, 0, 20);
        assert_eq!(state.reviews[&2].reply, 27);
        assert_eq!(state.reviews[&2].selected, "2/file.ts");
        assert_eq!(state.reviews[&3].reply, 7);
        state.changed(2, 28, 0);
        assert_eq!(state.reviews[&2].reply, 27);
        state.changed(2, 27, 0);
        assert!(!state.reviews.contains_key(&2));
        assert_eq!(state.reviews[&3].selected, "3/file.ts");
        state.changed(3, 0, 0);
        assert!(state.reviews.is_empty());
    }

    #[test]
    fn a_stream_or_intermediate_assistant_message_cannot_back_a_review() {
        let mut messages = vec![
            Message::User("task".into()),
            Message::Assistant("first".into()),
        ];
        assert!(!reply_is_final(&messages, 1, true, false));
        assert!(!reply_is_final(&messages, 1, false, true));
        assert!(reply_is_final(&messages, 1, false, false));
        messages.push(Message::Assistant("done".into()));
        assert!(!reply_is_final(&messages, 1, false, false));
        messages.push(Message::User("next task".into()));
        assert!(reply_is_final(&messages, 2, true, false));
        assert!(!reply_is_final(&messages, 3, false, false));
        assert!(!reply_is_final(&messages, 4, false, false));

        // Matches assistant_closes_turn when a completed reply is followed by trailing tools/deck.
        let trailing = vec![
            Message::User("task".into()),
            Message::Assistant("summary".into()),
            Message::Tool {
                title: "Cleanup".into(),
                body: "done".into(),
                info: None,
                expanded: false,
            },
            Message::Deck,
        ];
        assert!(!reply_is_final(&trailing, 1, true, false));
        assert!(!reply_is_final(&trailing, 1, false, true));
        assert!(reply_is_final(&trailing, 1, false, false));
    }

    #[test]
    fn display_separators_do_not_rewrite_foreign_paths_or_uris() {
        let local = if cfg!(windows) {
            r"src\clock.ts"
        } else {
            "src/clock.ts"
        };
        assert_eq!(&*display_path("src/clock.ts"), local);
        for path in ["/work/a.rs", "remote://tree/a.rs"] {
            assert_eq!(&*display_path(path), path);
        }
    }
}
