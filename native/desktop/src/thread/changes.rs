//! Read-only changes for one assistant turn. The adapter provides counts and
//! unified diffs. Expanding a row never opens the path or executes a Git command.
use std::{
    cmp::Reverse,
    collections::HashMap,
    sync::{Arc, LazyLock},
};

use gpui::{
    AnyElement, ClipboardItem, Context, Div, FontWeight, HighlightStyle, Image, ImageFormat,
    KeyDownEvent, MouseButton, Role, SharedString, Stateful, StyledText, div, img, prelude::*, px,
};
use gpui_component::tooltip::Tooltip;

use crate::{
    Workbench,
    session::FileChange,
    ui::{Theme, col, icon, row, test_target},
};

mod diff;
mod review;
mod undo;
pub(super) mod working;

use diff::preview;

const SHOWN: usize = 3;
const PADDING: f32 = 8.;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Turn(usize, usize);

#[derive(Clone, Copy)]
struct RowView {
    width: f32,
    live: bool,
    theme: Theme,
}

#[derive(Default)]
pub(super) struct Changes {
    cards: HashMap<Turn, Card>,
    reviews: HashMap<usize, review::Review>,
    comparisons: working::Comparisons,
}

#[cfg(feature = "visual-tests")]
impl Workbench {
    pub(crate) fn displayed_changes_state(
        &self,
        session_ix: usize,
        msg_ix: usize,
    ) -> (bool, bool, usize) {
        self.thread
            .changes
            .cards
            .get(&Turn(session_ix, msg_ix))
            .map(|card| (card.collapsed, card.show_all, card.open.len()))
            .unwrap_or_default()
    }
}

#[derive(Default)]
struct Card {
    collapsed: bool,
    show_all: bool,
    open: HashMap<String, usize>,
}

enum Toggle {
    Card,
    More,
    File(usize, SharedString),
}

impl Card {
    fn file_open(&self, path: &str) -> bool {
        !self.collapsed && self.open.contains_key(path)
    }

    /// True when the list item might shrink and needs a scroll anchor.
    fn toggle(&mut self, target: &Toggle) -> bool {
        match target {
            Toggle::Card => {
                self.collapsed = !self.collapsed;
                // Collapsing the card closes open file rows while keeping the show-all choice.
                if self.collapsed {
                    self.open.clear();
                }
                self.collapsed
            }
            Toggle::More => {
                self.show_all = !self.show_all;
                if !self.show_all {
                    self.open.retain(|_, index| *index < SHOWN);
                }
                !self.show_all
            }
            Toggle::File(index, path) => {
                if self.open.remove(path.as_ref()).is_some() {
                    true
                } else {
                    self.open.insert(path.to_string(), *index);
                    false
                }
            }
        }
    }
}

impl Changes {
    pub(super) fn changed(&mut self, session_ix: usize, from: usize, prepended: usize) {
        self.review_changed(session_ix, from, prepended);
        self.comparisons.changed(session_ix, from, prepended);
        if prepended == 0 {
            self.cards
                .retain(|turn, _| turn.0 != session_ix || turn.1 <= from);
        } else if !self.cards.is_empty() {
            self.cards = std::mem::take(&mut self.cards)
                .into_iter()
                .map(|(mut turn, state)| {
                    if turn.0 == session_ix && turn.1 >= from {
                        turn.1 += prepended;
                    }
                    (turn, state)
                })
                .collect();
        }
    }

    pub(super) fn render(
        &self,
        (session_ix, msg_ix): (usize, usize),
        files: &[FileChange],
        width: f32,
        live: bool,
        t: Theme,
        cx: &mut Context<Workbench>,
    ) -> AnyElement {
        if files.is_empty() {
            return div().into_any_element();
        }
        let turn = Turn(session_ix, msg_ix);
        let initial = Card::default();
        let state = self.cards.get(&turn).unwrap_or(&initial);
        let open = !state.collapsed;
        let mut panel = col()
            .id(SharedString::from(format!("changes-{session_ix}-{msg_ix}")))
            .aria_label(t.tr("Changes", "改动"))
            .w_full()
            .min_w_0()
            .mt(px(14.))
            .mb(px(6.))
            .p(px(PADDING - 0.5))
            .rounded(px(9.6))
            .bg(t.c("bg-code-block"))
            .border(px(0.5))
            .border_color(t.c("code-block-border"))
            .text_size(px(t.ui - 0.5))
            .line_height(px(t.ui + 5.))
            .text_color(t.c("thread-ink"))
            .gap(px(2.))
            // Let the focused button receive Enter/Space, without starting a
            // drag or a selection on the thread's canvas behind the card.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(turn.header(files, open, width, live, t, cx));
        let body = if open {
            let mut list = col().w_full().min_w_0().gap(px(2.));
            let hidden = files.len().saturating_sub(SHOWN);
            let view = RowView {
                width,
                live,
                theme: t,
            };
            for (index, file) in visible_files(files, state.show_all).into_iter().enumerate() {
                let expanded = state.file_open(&file.path);
                list = list.child(turn.file(index, file, expanded, view, cx));
            }
            if hidden > 0 {
                let all = state.show_all;
                let label = more_label(hidden, all, t.zh);
                list = list.child(
                    button("changes-more", label.clone().into(), t)
                        .aria_expanded(all)
                        .w_full()
                        .h(px(30.))
                        .px(px(6.))
                        .gap(px(8.))
                        .text_color(t.c("thread-muted"))
                        .hover(|s| s.bg(t.c("thread-hover")).text_color(t.c("thread-ink")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            turn.toggle(Toggle::More, this, cx);
                        }))
                        .child(crate::ui::chevron_down_up(
                            ("changes-more-chev", turn.1),
                            all,
                            16.,
                            t.c("thread-muted"),
                            t,
                        ))
                        .child(div().min_w_0().truncate().child(label)),
                );
            }
            Some(list.into_any_element())
        } else {
            None
        };
        panel = panel.child(crate::ui::disclosure_enter(
            ("changes-card-body", turn.1),
            open,
            t,
            body,
        ));
        panel.into_any_element()
    }
}

fn visible_files(files: &[FileChange], all: bool) -> Vec<&FileChange> {
    let mut ordered: Vec<_> = files.iter().collect();
    // A stable sort keeps the order in which files appeared in this turn.
    ordered.sort_by_key(|f| Reverse(f.additions as u128 + f.deletions as u128));
    if !all {
        ordered.truncate(SHOWN);
    }
    ordered
}

fn summary(files: &[FileChange], t: Theme) -> (String, u128, u128) {
    let label = match (t.zh, files.len()) {
        (true, n) => format!("{n} 个文件有改动"),
        (false, 1) => "1 file changed".into(),
        (false, n) => format!("{n} files changed"),
    };
    let added = files.iter().map(|f| f.additions as u128).sum();
    let removed = files.iter().map(|f| f.deletions as u128).sum();
    (label, added, removed)
}

// The adapter normalizes relative paths to '/'. Preserve the raw key for
// lookup, but show and copy local paths using the platform's separators.
fn display_path(path: &str) -> SharedString {
    if cfg!(windows) && !path.starts_with('/') && !path.contains("://") {
        path.replace('/', "\\").into()
    } else {
        path.to_owned().into()
    }
}

fn more_label(hidden: usize, all: bool, zh: bool) -> String {
    match (all, zh, hidden) {
        (true, true, _) => "收起".into(),
        (true, false, _) => "Show fewer files".into(),
        (false, true, _) => format!("再显示 {hidden} 个文件"),
        (false, false, 1) => "Show 1 more file".into(),
        (false, false, _) => format!("Show {hidden} more files"),
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(path)
}

fn button(id: &'static str, label: SharedString, t: Theme) -> Stateful<Div> {
    test_target(row(), id)
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.shadow(crate::ui::elevated_card_shadow(t, t.c("focus-ring-color"))))
        .rounded(px(7.))
        .cursor_pointer()
}

fn icon_button(id: (&'static str, usize), label: SharedString, t: Theme) -> Stateful<Div> {
    row()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.shadow(crate::ui::elevated_card_shadow(t, t.c("focus-ring-color"))))
        .rounded(px(7.))
        .cursor_pointer()
}

fn counts(additions: impl std::fmt::Display, deletions: impl std::fmt::Display, t: Theme) -> Div {
    row()
        .flex_none()
        .gap(px(4.))
        .child(
            div()
                .text_color(t.c("thread-add"))
                .child(format!("+{additions}")),
        )
        .child(
            div()
                .text_color(t.c("thread-del"))
                .child(format!("−{deletions}")),
        )
}

impl Turn {
    fn toggle(self, target: Toggle, app: &mut Workbench, cx: &mut Context<Workbench>) {
        cx.stop_propagation();
        let Turn(session_ix, msg_ix) = self;
        let Some(session) = app.sessions.get(session_ix) else {
            return;
        };
        if msg_ix >= session.list.item_count() {
            return;
        }
        let state = app.thread.changes.cards.entry(self).or_default();
        if state.toggle(&target) {
            super::anchor_list_before_collapse(&session.list, msg_ix, msg_ix);
        }
        session.list.remeasure_items(msg_ix..msg_ix + 1);
        cx.notify();
    }

    fn header(
        self,
        files: &[FileChange],
        open: bool,
        width: f32,
        live: bool,
        t: Theme,
        cx: &mut Context<Workbench>,
    ) -> Div {
        let label = if open {
            t.tr("Collapse file changes", "收起改动列表")
        } else {
            t.tr("Expand file changes", "展开改动列表")
        };
        let (summary, added, removed) = summary(files, t);
        let toggle = button("changes-toggle", label.into(), t)
            .aria_expanded(open)
            .min_h(px(26.))
            .min_w_0()
            .flex_wrap()
            .pl(px(6.))
            .pr(px(9.))
            .gap_x(px(7.))
            .gap_y(px(4.))
            .text_size(px(t.ui))
            .hover(|s| s.bg(t.c("bg-hover")))
            .active(|s| s.bg(t.c("bg-selected")))
            .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
            .on_click(cx.listener(move |this, _, _, cx| {
                self.toggle(Toggle::Card, this, cx);
            }))
            .child(crate::ui::chevron(
                ("changes-toggle-chev", self.1),
                open,
                14.,
                t.c("thread-muted"),
                t,
            ))
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .whitespace_nowrap()
                    .child(summary),
            )
            .child(counts(added, removed, t));
        let leading_file = visible_files(files, false)
            .first()
            .map(|file| file_name(&file.path));
        row()
            .w_full()
            .min_w_0()
            .flex_wrap()
            .gap_x(px(10.))
            .gap_y(px(6.))
            .when(open, |d| d.pb(px(4.)))
            .child(toggle)
            .child(actions(
                self,
                width - PADDING * 2. < 480.,
                live,
                leading_file,
                t,
                cx,
            ))
    }

    fn file(
        self,
        index: usize,
        file: &FileChange,
        open: bool,
        view: RowView,
        cx: &mut Context<Workbench>,
    ) -> Stateful<Div> {
        let RowView {
            width,
            live,
            theme: t,
        } = view;
        let key: SharedString = file.path.clone().into();
        let path = display_path(&file.path);
        let short_name = file_name(&file.path);
        let first_line = diff::first_changed_line(&file.preview);
        let mut name = StyledText::new(path.clone());
        // Match relativePath's native separators. Only slash-separated
        // directories have a muted prefix in the renderer.
        if let Some(cut) = path.rfind('/') {
            name = name.with_highlights([(
                0..cut + 1,
                HighlightStyle {
                    color: Some(t.c("thread-faint")),
                    ..Default::default()
                },
            )]);
        }
        let tip = path.clone();
        let key_path = key.clone();
        let open_path = key.clone();
        let git_path = key.clone();
        let open_label: SharedString = if t.zh {
            format!("打开 {short_name}")
        } else {
            format!("Open {short_name}")
        }
        .into();
        let git_label: SharedString = if t.zh {
            format!("在 Git 中对比 {short_name}")
        } else {
            format!("Compare {short_name} in Git")
        }
        .into();
        let id = if index == 0 {
            "changes-file"
        } else {
            "changes-next-file"
        };
        let control = button(id, path.clone(), t)
            .aria_expanded(open)
            .flex_1()
            .min_w_0()
            .h(px(30.))
            .px(px(6.))
            .gap(px(8.))
            .when(open, |d| d.bg(t.c("thread-hover")))
            .hover(|s| s.bg(t.c("thread-hover")))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, _, cx| {
                self.toggle(Toggle::File(index, key.clone()), this, cx);
            }))
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                // Scope copying to the focused row. Check the live state in
                // case a collapse just removed this preview before repaint.
                if crate::keys::matches_binding(&ev.keystroke, "Mod+C")
                    && !ev.keystroke.is_ime_in_progress()
                    && this.active == self.0
                    && this.overlay.is_none()
                    && !this.composer.editor_focused(window, cx)
                    && !this.thread.selection.borrow().has_selection()
                    && this
                        .thread
                        .changes
                        .cards
                        .get(&self)
                        .is_some_and(|card| card.file_open(&key_path))
                {
                    cx.stop_propagation();
                    cx.write_to_clipboard(ClipboardItem::new_string(path.to_string()));
                    this.notice(t.tr("Path copied", "已复制路径"), cx);
                }
            }))
            .child(file_icon(&file.path, t))
            .child(div().flex_1().min_w_0().truncate().child(name))
            .child(counts(file.additions, file.deletions, t));
        let show_row_actions = live && (width >= 340. || open);
        let row_bar = if show_row_actions {
            let open_tip = open_label.clone();
            let git_tip = git_label.clone();
            row()
                .w_full()
                .min_w_0()
                .gap(px(2.))
                .group("changes-file-row")
                .child(control)
                .child(
                    icon_button(("changes-row-open", index), open_label, t)
                        .flex_none()
                        .size(px(24.))
                        .justify_center()
                        .opacity(if open { 1.0 } else { 0.0 })
                        .group_hover("changes-file-row", |s| s.opacity(1.0))
                        .focus_visible(|s| s.opacity(1.0).bg(t.c("thread-hover")))
                        .hover(|s| s.bg(t.c("thread-hover")))
                        .tooltip(move |window, cx| Tooltip::new(open_tip.clone()).build(window, cx))
                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            self.open_working_file(&open_path, first_line, this, window, cx);
                        }))
                        .child(icon("FolderOpenIcon", 13.5, t.c("thread-muted"))),
                )
                .child(
                    icon_button(("changes-row-git", index), git_label, t)
                        .flex_none()
                        .size(px(24.))
                        .justify_center()
                        .opacity(if open { 1.0 } else { 0.0 })
                        .group_hover("changes-file-row", |s| s.opacity(1.0))
                        .focus_visible(|s| s.opacity(1.0).bg(t.c("thread-hover")))
                        .hover(|s| s.bg(t.c("thread-hover")))
                        .tooltip(move |window, cx| Tooltip::new(git_tip.clone()).build(window, cx))
                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            self.open_live_git_file(&git_path, this, window, cx);
                        }))
                        .child(icon("GitBranchIcon", 13.5, t.c("thread-muted"))),
                )
                .into_any_element()
        } else {
            control.w_full().into_any_element()
        };
        col()
            .id(("changes-row", index))
            .w_full()
            .min_w_0()
            .child(row_bar)
            .child(crate::ui::disclosure_enter(
                ("changes-file-preview", self.1 * 1024 + index),
                open,
                t,
                open.then(|| preview(file, diff::Surface::Inline, t, cx).into_any_element()),
            ))
    }
}

fn actions(
    turn: Turn,
    compact: bool,
    live: bool,
    leading_file: Option<&str>,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let mut buttons = row().gap(px(4.)).ml_auto().flex_none();
    let choices: &[_] = if live {
        &[
            (
                "changes-undo",
                t.tr("Undo", "撤销更改"),
                "ArrowTurnBackwardIcon",
                false,
                None,
            ),
            (
                "changes-open",
                t.tr("Open file", "打开文件"),
                "FolderOpenIcon",
                false,
                None,
            ),
            (
                "changes-review",
                t.tr("Turn diff", "本轮快照"),
                "ViewIcon",
                false,
                None,
            ),
            (
                "changes-git",
                t.tr("Open Git", "打开 Git"),
                "GitBranchIcon",
                true,
                None,
            ),
        ]
    } else {
        &[
            (
                "changes-undo",
                t.tr("Undo", "撤销更改"),
                "ArrowTurnBackwardIcon",
                false,
                Some(t.tr(
                    "Read-only preview. No file changes were undone.",
                    "当前为只读预览，未撤销文件改动。",
                )),
            ),
            (
                "changes-review",
                t.tr("Review", "查看"),
                "ViewIcon",
                false,
                None,
            ),
            (
                "changes-commit",
                t.tr("Commit and open PR", "提交并创建 PR"),
                "GitPullRequestIcon",
                true,
                Some(t.tr(
                    "Read-only preview. No commit or pull request was created.",
                    "当前为只读预览，未提交或创建 PR。",
                )),
            ),
        ]
    };
    for &(id, label, glyph, primary, reason) in choices {
        let fg = if primary {
            t.c("primary-foreground")
        } else {
            t.c("thread-muted")
        };
        let hint = if let Some(reason) = reason {
            SharedString::from(format!("{label} · {reason}"))
        } else if live && id == "changes-open" {
            match leading_file {
                Some(name) if t.zh => SharedString::from(format!("打开 {name}")),
                Some(name) => SharedString::from(format!("Open {name}")),
                None => SharedString::from(label),
            }
        } else if live && id == "changes-review" {
            SharedString::from(t.tr("Review this turn's snapshot", "查看本轮改动快照"))
        } else if live && id == "changes-git" {
            SharedString::from(t.tr("Open workspace Git changes", "打开工作区 Git 改动"))
        } else {
            SharedString::from(label)
        };
        let action = button(id, hint.clone(), t)
            .h(px(26.))
            .justify_center()
            .font_weight(FontWeight::MEDIUM)
            .text_color(fg)
            .when(primary, |d| d.bg(t.c("primary-from")))
            .hover(move |s| {
                if primary {
                    s.bg(t.c("primary-hover-from"))
                } else {
                    s.bg(t.c("thread-hover")).text_color(t.c("thread-ink"))
                }
            })
            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                if let Some(reason) = reason {
                    this.notice(reason, cx);
                } else if live && id == "changes-undo" {
                    turn.open_undo(this, cx);
                } else if live && id == "changes-review" {
                    turn.focus_if_eligible(this, window, cx);
                    turn.open_review(this, cx);
                } else if live && id == "changes-git" {
                    turn.focus_if_eligible(this, window, cx);
                    if turn.files(this).is_some() {
                        this.close_turn_review(cx);
                        this.show_pane(Some(crate::Pane::Git), cx);
                    }
                } else {
                    turn.open_working(this, window, cx);
                }
            }));
        buttons = buttons.child(if compact {
            action.w(px(26.)).child(icon(glyph, 14., fg))
        } else {
            action.px(px(9.)).whitespace_nowrap().child(label)
        });
    }
    buttons
}

// The built-in Material Icon Theme is already a pinned desktop dependency.
// Load only common types, once each. Never resolve a host-supplied file URL.
fn file_icon(path: &str, t: Theme) -> impl IntoElement {
    macro_rules! svg {
        ($name:literal) => {{
            static ICON: LazyLock<Arc<Image>> = LazyLock::new(|| {
                Arc::new(Image::from_bytes(
                    ImageFormat::Svg,
                    include_bytes!(concat!(
                        "../../../../node_modules/material-icon-theme/icons/",
                        $name,
                        ".svg"
                    ))
                    .to_vec(),
                ))
            });
            ICON.clone()
        }};
    }
    let name = path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let ext = name.rsplit_once('.').map_or("", |(_, ext)| ext);
    let icon = match ext {
        "ts" | "mts" | "cts" => svg!("typescript"),
        "tsx" => svg!("react_ts"),
        "js" | "mjs" | "cjs" => svg!("javascript"),
        "jsx" => svg!("react"),
        "json" if name == "package.json" => svg!("nodejs"),
        "json" => svg!("json"),
        "md" => svg!("markdown"),
        "rs" => svg!("rust"),
        "toml" if !t.dark => svg!("toml_light"),
        "toml" => svg!("toml"),
        "py" => svg!("python"),
        "html" => svg!("html"),
        "css" => svg!("css"),
        "sh" => svg!("console"),
        "txt" => svg!("document"),
        "yml" | "yaml" => svg!("yaml"),
        _ => svg!("file"),
    };
    img(icon).size(px(16.)).flex_none()
}

#[cfg(test)]
mod tests {
    use super::diff::diff_highlights;
    use super::*;

    fn file(path: &str, additions: usize, deletions: usize) -> FileChange {
        FileChange {
            path: path.into(),
            additions,
            deletions,
            created: false,
            preview: String::new(),
        }
    }

    #[test]
    fn most_changed_files_come_first_without_breaking_turn_order_for_ties() {
        let files = [
            file("src/z.ts", 1, 1),
            file("src/a.ts", 2, 0),
            file("src/b.ts", 1, 0),
            file("src/删除.ts", 0, 10),
        ];
        let names = |all| {
            visible_files(&files, all)
                .into_iter()
                .map(|f| f.path.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(false), ["src/删除.ts", "src/z.ts", "src/a.ts"]);
        assert_eq!(
            names(true),
            ["src/删除.ts", "src/z.ts", "src/a.ts", "src/b.ts"]
        );
        assert_eq!(
            more_label(files.len() - SHOWN, false, false),
            "Show 1 more file"
        );
        assert_eq!(more_label(3, false, true), "再显示 3 个文件");
        assert_eq!(more_label(3, true, true), "收起");
    }

    #[test]
    fn opening_two_previews_and_collapsing_the_card_keeps_the_list_size_choice() {
        let mut card = Card::default();
        let first = Toggle::File(0, r"src\clock.ts".into());
        let second = Toggle::File(1, "src/测试.ts".into());
        assert!(!card.toggle(&Toggle::More));
        assert!(!card.toggle(&first));
        assert!(!card.toggle(&second));
        assert!(card.toggle(&first));
        assert_eq!(card.open.len(), 1);
        assert!(card.file_open("src/测试.ts"));
        assert!(!card.file_open(r"src\clock.ts"));
        assert!(!card.toggle(&Toggle::File(3, "hidden.rs".into())));
        assert!(card.toggle(&Toggle::More));
        assert!(!card.file_open("hidden.rs"));
        assert!(card.file_open("src/测试.ts"));
        assert!(!card.toggle(&Toggle::More));
        assert!(card.toggle(&Toggle::Card));
        assert!(card.open.is_empty());
        assert!(!card.file_open("src/测试.ts"));
        assert!(!card.toggle(&Toggle::Card));
        assert!(card.show_all);
        assert!(card.toggle(&Toggle::More));
    }

    #[test]
    fn prepending_history_and_replacing_a_tail_only_move_the_affected_turns() {
        let mut state = Changes::default();
        for turn in [Turn(0, 2), Turn(0, 5), Turn(1, 5)] {
            state.cards.entry(turn).or_default().toggle(&Toggle::More);
        }
        state.changed(0, 5, 3);
        assert!(state.cards[&Turn(0, 8)].show_all);
        assert!(!state.cards.contains_key(&Turn(0, 5)));
        state.changed(0, 2, 0);
        assert_eq!(state.cards.len(), 2);
        assert!(state.cards[&Turn(0, 2)].show_all);
        assert!(state.cards[&Turn(1, 5)].show_all);
    }

    #[test]
    fn diff_colors_follow_real_line_prefixes_without_splitting_unicode() {
        let body =
            "--- a/代码\n+++ b/代码\n@@ -2 +2 @@\n- 旧值\n+ 新值 🦊\n context\n+++ literal\n…";
        for dark in [false, true] {
            let t = Theme {
                dark,
                zh: true,
                ui: 13.,
                prose: 14.,
                reduce_motion: false,
                reduce_transparency: false,
            };
            let edits = diff_highlights(body, t)
                .filter_map(|(range, style)| style.background_color.map(|bg| (&body[range], bg)))
                .collect::<Vec<_>>();
            assert_eq!(
                edits,
                [
                    ("- 旧值", t.c("diff-del")),
                    ("+ 新值 🦊", t.c("diff-add")),
                    ("+++ literal", t.c("diff-add")),
                ]
            );
        }
    }

    #[test]
    fn first_changed_line_tracks_hunk_additions_deletions_and_context() {
        assert_eq!(diff::first_changed_line(""), None);
        assert_eq!(
            diff::first_changed_line(
                "--- a/src/a.rs\n+++ b/src/a.rs\n@@ -10,4 +12,5 @@\n ctx1\n ctx2\n+added\n"
            ),
            Some(14)
        );
        assert_eq!(
            diff::first_changed_line("@@ -5,2 +5,0 @@\n-removed\n"),
            Some(5)
        );
        assert_eq!(
            diff::first_changed_line("@@ -0,0 +1,2 @@\n+line 1\n+line 2\n"),
            Some(1)
        );
        assert_eq!(
            diff::first_changed_line("@@ -0,0 +0,0 @@\n-empty\n"),
            Some(1)
        );
    }
}
