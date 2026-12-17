//! The textarea keeps focus. Painting, keyboard movement and acceptance all use
//! the same filtered rows, including when the query narrows to one or no files.
use gpui::{App, Context, FontWeight, Role, ScrollHandle, Window, div, prelude::*, px};

use super::{
    ComposerMenu, SLASH_COMMANDS, SlashSpec, Workbench, active_mention_query, active_slash_query,
};
use crate::ui::{col, icon, row, scrollbar};

#[derive(Default)]
pub(super) struct Highlight {
    index: usize,
    scroll: ScrollHandle,
}

impl Highlight {
    fn reset(&mut self) {
        self.index = 0;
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
    File { path: String, scope: String },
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
        .map(|(path, scope)| Choice::File { path, scope })
        .collect()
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

    pub(super) fn sync_inline_trigger_menu(&mut self, text: &str) {
        if active_slash_query(text).is_some() {
            self.composer.open_menu = Some(ComposerMenu::Slash);
        } else if active_mention_query(text).is_some() {
            self.composer.open_menu = Some(ComposerMenu::Mention);
        } else {
            self.dismiss_inline_menu();
            return;
        }
        self.composer.highlight.reset();
    }

    fn inline_choices(&self, text: &str) -> Vec<Choice> {
        match self.composer.open_menu {
            Some(ComposerMenu::Slash) => {
                active_slash_query(text).map(slash_rows).unwrap_or_default()
            }
            Some(ComposerMenu::Mention) => active_mention_query(text)
                .map(|(_, query)| file_rows(query, self.mention_candidates()))
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    pub(super) fn inline_open(&self, cx: &App) -> bool {
        if !matches!(
            self.composer.open_menu,
            Some(ComposerMenu::Slash | ComposerMenu::Mention)
        ) || self.composer.is_composing(cx)
        {
            return false;
        }
        // These triggers currently complete the last token. Never replace text
        // from an old popup after the user moved the caret or selected a range.
        let input = self.composer.input.read(cx);
        let end = input.text().len();
        input.selected_range() == (end..end)
    }

    pub(super) fn step_inline(&mut self, down: bool, window: &Window, cx: &mut Context<Self>) {
        if self.composer.editor_focused(window, cx) && self.inline_open(cx) {
            let count = self.inline_choices(&self.composer.value(cx)).len();
            if self.composer.highlight.step(count, down) {
                cx.stop_propagation();
                cx.notify();
            }
        }
    }

    pub(super) fn accept_inline(
        &mut self,
        clicked: Option<(usize, &str)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.inline_open(cx) {
            return false;
        }
        let text = self.composer.value(cx);
        let choices = self.inline_choices(&text);
        let index = clicked.map_or(self.composer.highlight.index, |(idx, _)| idx);
        let Some(choice) = choices.get(index) else {
            return false;
        };
        // A click can arrive after a new query changed the meaning of this row.
        if clicked.is_some_and(|(_, name)| name != choice.name()) {
            return false;
        }
        match choice {
            Choice::Slash(spec) => self.apply_slash_command(spec.command, window, cx),
            Choice::File { path, .. } => {
                let Some((at, _)) = active_mention_query(&text) else {
                    return false;
                };
                let prefix = &text[..at];
                self.composer
                    .set_value(format!("{prefix}@{path} "), window, cx);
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
        if choices.is_empty() {
            panel = panel.child(
                div()
                    .px(px(8.))
                    .py(px(6.))
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .child(empty),
            );
        } else {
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
            for (idx, choice) in choices.into_iter().enumerate() {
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
                    .on_mouse_move(cx.listener(move |this, _, _, cx| {
                        if this.active == active
                            && this.composer.open_menu == Some(kind)
                            && !this.composer.is_composing(cx)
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
                        if this.active == active && this.composer.open_menu == Some(kind) {
                            this.accept_inline(Some((idx, &name)), window, cx);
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
}
