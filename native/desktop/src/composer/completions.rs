//! The textarea keeps focus. Painting, keyboard movement and acceptance all use
//! the same filtered rows, including when the query narrows to one or no files.
mod live;

use gpui::{
    App, Context, FontWeight, Role, ScrollHandle, SharedString, Window, div, prelude::*, px,
};

use super::{
    ComposerMenu, SLASH_COMMANDS, SlashSpec, Workbench, active_mention_query, active_slash_query,
};
use crate::ui::{col, icon, row, scrollbar};
use live::Feedback;

pub(super) struct MentionTarget {
    session: usize,
    project: String,
    workspace: usize,
}

#[derive(Clone, Copy)]
pub(super) enum Accept<'a> {
    Enter,
    Tab,
    Click(usize, &'a str),
}

#[derive(Default)]
pub(super) struct Highlight {
    index: usize,
    scroll: ScrollHandle,
    revision: u64,
}

impl Highlight {
    fn reset(&mut self) {
        self.index = 0;
        self.revision = self.revision.wrapping_add(1);
        self.scroll.scroll_to_top_of_item(0);
    }

    fn step(&mut self, count: usize, down: bool) -> bool {
        if count == 0 {
            return false;
        }
        let index = if self.index < count { self.index } else { 0 };
        self.index = if down {
            (index + 1) % count
        } else if index == 0 {
            count - 1
        } else {
            index - 1
        };
        self.scroll.scroll_to_item(self.index);
        true
    }
}

enum Choice {
    Slash(&'static SlashSpec),
    File {
        path: SharedString,
        scope: SharedString,
    },
}

#[derive(Default)]
struct Choices {
    rows: Vec<Choice>,
    feedback: Option<Feedback>,
}

impl Choices {
    fn selection(&self, highlighted: usize, accept: Accept<'_>) -> Option<&Choice> {
        match accept {
            Accept::Enter | Accept::Tab => self.rows.get(highlighted),
            // The same row can acquire a different meaning after a refresh.
            Accept::Click(index, name) => self.rows.get(index).filter(|row| row.name() == name),
        }
    }
}

impl Choice {
    fn name(&self) -> &str {
        match self {
            Self::Slash(spec) => spec.command,
            Self::File { path, .. } => path,
        }
    }
}

fn slash_rows(query: &str) -> Vec<Choice> {
    let query = query.to_ascii_lowercase();
    SLASH_COMMANDS
        .iter()
        .filter(|spec| spec.command[1..].starts_with(&query))
        .map(Choice::Slash)
        .collect()
}

fn file_rows(query: &str, files: Vec<(String, String)>) -> Vec<Choice> {
    let query = query.to_lowercase();
    files
        .into_iter()
        .filter(|(path, _)| path.to_lowercase().contains(&query))
        .map(|(path, scope)| Choice::File {
            path: path.into(),
            scope: scope.into(),
        })
        .collect()
}

fn replace_mention(text: &str, path: &str) -> Option<String> {
    let (at, _) = active_mention_query(text)?;
    Some(format!("{}@{path} ", &text[..at]))
}

// Inline completion replaces only the last token in committed text.
fn can_complete(composing: bool, selection: std::ops::Range<usize>, end: usize) -> bool {
    !composing && selection == (end..end)
}

impl Workbench {
    pub(super) fn dismiss_inline_menu(&mut self) {
        if matches!(
            self.composer.open_menu,
            Some(ComposerMenu::Slash | ComposerMenu::Mention)
        ) {
            self.composer.open_menu = None;
        }
    }

    pub(super) fn sync_inline_trigger_menu(
        &mut self,
        text: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if active_slash_query(text).is_some() {
            self.composer.open_menu = Some(ComposerMenu::Slash);
        } else if let Some((_, query)) = active_mention_query(text) {
            self.composer.open_menu = Some(ComposerMenu::Mention);
            if self.live.is_some() {
                // A keyboard choice can arrive before the next paint.
                self.prepare_mention_list(query, false, window, cx);
            }
        } else {
            self.dismiss_inline_menu();
            return;
        }
        self.composer.highlight.reset();
    }

    fn inline_choices(&self, text: &str) -> Choices {
        let rows = match self.composer.open_menu {
            Some(ComposerMenu::Slash) => {
                active_slash_query(text).map(slash_rows).unwrap_or_default()
            }
            Some(ComposerMenu::Mention) => {
                let Some((_, query)) = active_mention_query(text) else {
                    return Choices::default();
                };
                if self.live.is_some() {
                    return self.live_mention_choices(query);
                }
                file_rows(query, self.preview_mention_candidates())
            }
            _ => Vec::new(),
        };
        Choices {
            rows,
            feedback: None,
        }
    }

    pub(super) fn inline_open(&self, cx: &App) -> bool {
        if !matches!(
            self.composer.open_menu,
            Some(ComposerMenu::Slash | ComposerMenu::Mention)
        ) {
            return false;
        }
        let input = self.composer.input.read(cx);
        can_complete(
            input.is_composing(),
            input.selected_range(),
            input.text().len(),
        )
    }

    pub(super) fn step_inline(&mut self, down: bool, window: &Window, cx: &mut Context<Self>) {
        if self.composer.editor_focused(window, cx) && self.inline_open(cx) {
            let count = self.inline_choices(&self.composer.value(cx)).rows.len();
            if self.composer.highlight.step(count, down) {
                cx.stop_propagation();
                cx.notify();
            }
        }
    }

    pub(super) fn accept_inline(
        &mut self,
        accept: Accept<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.composer.editor_focused(window, cx) || !self.inline_open(cx) {
            return false;
        }
        let text = self.composer.value(cx);
        let choices = self.inline_choices(&text);
        let Some(choice) = choices.selection(self.composer.highlight.index, accept) else {
            if matches!(accept, Accept::Enter)
                && let Some(feedback) = choices.feedback
            {
                if feedback.retryable() {
                    self.retry_live_mentions(window, cx);
                }
                return feedback.blocks_submit();
            }
            return false;
        };
        match choice {
            Choice::Slash(spec) => self.apply_slash_command(spec.command, window, cx),
            Choice::File { path, .. } => {
                let Some(updated) = replace_mention(&text, path) else {
                    return false;
                };
                self.composer.set_value(updated, window, cx);
                self.composer.focus(window, cx);
                cx.notify();
            }
        }
        true
    }

    pub(super) fn render_inline_popover(
        &self,
        kind: ComposerMenu,
        width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = self.theme;
        let slash = kind == ComposerMenu::Slash;
        let (menu_id, item_id, heading, empty) = if slash {
            (
                "composer-menu-slash",
                "composer-slash-item",
                t.tr("Commands", "命令"),
                t.tr("No matching commands", "没有匹配的命令"),
            )
        } else {
            (
                "composer-menu-mention",
                "composer-mention-item",
                t.tr("Files", "文件"),
                t.tr("No matching files", "没有匹配的文件"),
            )
        };
        let choices = self.inline_choices(&self.composer.value(cx));
        let mut panel = col().gap(px(2.)).child(
            div()
                .px(px(8.))
                .py(px(4.))
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-tertiary"))
                .child(heading),
        );
        let revision = self.composer.highlight.revision;
        if let Some(feedback) = choices.feedback {
            let label = feedback.label(t);
            let status = div()
                .id("composer-mention-status")
                .px(px(8.))
                .py(px(6.))
                .text_size(px(12.))
                .text_color(t.c(if feedback.error() {
                    "danger"
                } else {
                    "text-tertiary"
                }))
                .aria_label(label)
                .child(label)
                .when(!feedback.retryable(), |d| d.role(Role::Status))
                .when(feedback.retryable(), |d| {
                    d.role(Role::Button)
                        .cursor_pointer()
                        .rounded(px(8.))
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                            window.prevent_default()
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if this.composer.highlight.revision == revision {
                                this.retry_live_mentions(window, cx);
                            }
                        }))
                });
            panel = panel.child(status);
        }
        if choices.rows.is_empty() && choices.feedback.is_none_or(Feedback::partial) {
            panel = panel.child(
                div()
                    .px(px(8.))
                    .py(px(6.))
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .child(empty),
            );
        } else if !choices.rows.is_empty() {
            let highlight = &self.composer.highlight;
            let active = self.active;
            let mut list = col()
                .id("composer-completions")
                .role(Role::ListBox)
                .aria_label(heading)
                .gap(px(2.))
                .max_h(px(if slash { 280. } else { 340. }))
                .overflow_y_scroll()
                .track_scroll(&highlight.scroll);
            for (idx, choice) in choices.rows.into_iter().enumerate() {
                let selected = idx == highlight.index;
                let name = choice.name().to_owned();
                let line = row();
                #[cfg(feature = "visual-tests")]
                let line = crate::ui::test_target(line, &format!("{item_id}-{idx}"));
                let line = line
                    .id((item_id, idx))
                    .role(Role::ListBoxOption)
                    .aria_label(name.clone())
                    .aria_selected(selected)
                    .flex_shrink_0()
                    .px(px(8.))
                    .gap(px(8.))
                    .rounded(px(8.))
                    .justify_between()
                    .cursor_pointer()
                    .when(selected, |d| d.bg(t.c("bg-hover")).aria_active_descendant())
                    .on_mouse_move(cx.listener(move |this, _, window, cx| {
                        if this.active == active
                            && this.composer.open_menu == Some(kind)
                            && this.composer.highlight.revision == revision
                            && this.composer.editor_focused(window, cx)
                            && this.inline_open(cx)
                            && this.composer.highlight.index != idx
                        {
                            this.composer.highlight.index = idx;
                            cx.notify();
                        }
                    }))
                    .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                        window.prevent_default()
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.active == active
                            && this.composer.open_menu == Some(kind)
                            && this.composer.highlight.revision == revision
                        {
                            this.accept_inline(Accept::Click(idx, &name), window, cx);
                        }
                    }));
                let line = match choice {
                    Choice::Slash(spec) => line
                        .py(px(6.))
                        .aria_description(t.tr(spec.desc_en, spec.desc_zh))
                        .child(
                            col()
                                .min_w_0()
                                .flex_1()
                                .gap(px(1.))
                                .child(
                                    div()
                                        .text_size(px(t.ui))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("control-on"))
                                        .child(spec.command),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.c("text-tertiary"))
                                        .truncate()
                                        .child(t.tr(spec.desc_en, spec.desc_zh)),
                                ),
                        )
                        .child(
                            div()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded(px(5.))
                                .bg(t.c("bg-subtle"))
                                .text_size(px(11.))
                                .text_color(t.c("text-tertiary"))
                                .child(spec.source),
                        ),
                    Choice::File { path, scope } => line
                        .h(px(30.))
                        .aria_description(scope.clone())
                        .child(
                            row()
                                .gap(px(7.))
                                .min_w_0()
                                .flex_1()
                                .child(icon("File02Icon", 14., t.c("text-secondary")))
                                .child(div().text_size(px(12.5)).truncate().child(path)),
                        )
                        .child(
                            div()
                                .max_w(px(100.))
                                .truncate()
                                .text_size(px(11.))
                                .text_color(t.c("text-tertiary"))
                                .child(scope),
                        ),
                };
                list = list.child(line);
            }
            panel = panel.child(div().relative().child(list).child(scrollbar(
                "composer-completions-scroll",
                &highlight.scroll,
                t,
            )));
        }
        self.render_popup_surface(
            kind,
            menu_id,
            gpui::Anchor::BottomLeft,
            (width - 20.).clamp(220., 340.),
            panel,
            cx,
        )
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn highlighted_completion(&self, cx: &App) -> Option<String> {
        self.inline_choices(&self.composer.value(cx))
            .rows
            .get(self.composer.highlight.index)
            .map(|choice| choice.name().to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn down_selects_review_and_a_new_slash_query_starts_at_the_first_match() {
        let rows = slash_rows("");
        let mut highlight = Highlight::default();
        assert_eq!(rows[highlight.index].name(), "/compact");
        assert!(highlight.step(rows.len(), true));
        assert_eq!(rows[highlight.index].name(), "/review");
        highlight.reset();
        let filtered = slash_rows("C");
        assert_eq!(filtered[highlight.index].name(), "/compact");
        assert!(highlight.step(filtered.len(), false));
        assert_eq!(filtered[highlight.index].name(), "/clear");
        assert!(highlight.step(filtered.len(), true));
        assert_eq!(filtered[highlight.index].name(), "/compact");
    }

    #[test]
    fn file_navigation_uses_filtered_order_and_leaves_empty_results_to_the_editor() {
        let files = super::super::project_files("habit-tracker")
            .iter()
            .map(|path| (path.to_string(), "habit-tracker".to_owned()))
            .collect();
        let rows = file_rows("SRC/", files);
        let mut highlight = Highlight::default();
        assert!(highlight.step(rows.len(), false));
        assert_eq!(rows[highlight.index].name(), "src/streaks.ts");
        assert!(highlight.step(rows.len(), true));
        assert_eq!(rows[highlight.index].name(), "src/report.ts");
        assert!(highlight.step(rows.len(), true));
        assert_eq!(rows[highlight.index].name(), "src/calendar.ts");
        highlight.reset();
        assert!(!highlight.step(0, false));
        assert!(!highlight.step(0, true));
    }

    #[test]
    fn only_the_last_committed_mention_is_replaced() {
        assert_eq!(
            replace_mention("检查 @old.rs\n再看 ＠说", "src/说明 文件.md").as_deref(),
            Some("检查 @old.rs\n再看 @src/说明 文件.md ")
        );
        assert_eq!(replace_mention("@", "lib.rs").as_deref(), Some("@lib.rs "));
        assert_eq!(replace_mention("mail@example.org", "lib.rs"), None);
        assert_eq!(replace_mention("mail＠example.org", "lib.rs"), None);
        assert_eq!(replace_mention("@old.rs next", "lib.rs"), None);
    }

    #[test]
    fn preedit_moved_caret_and_selection_never_accept_a_completion() {
        let end = "检查 @文件".len();
        assert!(!can_complete(true, end..end, end));
        assert!(!can_complete(false, 0..0, end));
        assert!(!can_complete(false, 0..end, end));
        assert!(can_complete(false, end..end, end));
    }

    #[test]
    fn keyboard_and_pointer_share_rows_but_stale_clicks_are_ignored() {
        let choices = Choices {
            rows: file_rows(
                "src",
                vec![
                    ("src/a.rs".into(), "repo".into()),
                    ("src/b.rs".into(), "repo".into()),
                ],
            ),
            ..Choices::default()
        };
        for accept in [Accept::Enter, Accept::Tab, Accept::Click(1, "src/b.rs")] {
            assert_eq!(choices.selection(1, accept).unwrap().name(), "src/b.rs");
        }
        assert_eq!(
            choices
                .selection(1, Accept::Click(0, "src/a.rs"))
                .unwrap()
                .name(),
            "src/a.rs"
        );
        assert!(choices.selection(1, Accept::Click(0, "old.rs")).is_none());
        assert!(choices.selection(0, Accept::Click(2, "src/a.rs")).is_none());
    }
}
