use super::{Page, State, Theme, Workbench, file_row};
use gpui::{
    Context, Div, FocusHandle, KeyDownEvent, ListOffset, ListState, MouseButton, Role, Stateful,
    Window, div, list, prelude::*, px,
};

pub(super) const ROW_HEIGHT: f32 = 30.;

pub(super) fn navigation_hint(t: Theme) -> &'static str {
    t.tr(
        "Use ↑ or ↓ to move between files. Press Enter to toggle the diff.",
        "按 ↑ 或 ↓ 切换文件，按 Enter 展开或收起差异。",
    )
}

// Keep focus on the list so recycling a row never drops keyboard navigation.
struct Cursor {
    focus: FocusHandle,
    index: Option<usize>,
}

impl Cursor {
    fn current(&self, list: &ListState, len: usize) -> usize {
        self.index
            .unwrap_or_else(|| list.logical_scroll_top().item_ix.min(len.saturating_sub(1)))
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Move(usize),
    Toggle,
}

fn action(
    key: &str,
    index: usize,
    len: usize,
    height: f32,
    expanded: bool,
    held: bool,
) -> Option<Action> {
    if index >= len {
        return None;
    }
    let page = ((height / ROW_HEIGHT) as usize).saturating_sub(1).max(1);
    let last = len - 1;
    Some(match key {
        "up" => Action::Move(index.saturating_sub(1)),
        "down" => Action::Move((index + 1).min(last)),
        "home" => Action::Move(0),
        "end" => Action::Move(last),
        "pageup" => Action::Move(index.saturating_sub(page)),
        "pagedown" => Action::Move(index.saturating_add(page).min(last)),
        "enter" if !held => Action::Toggle,
        "left" if expanded && !held => Action::Toggle,
        "right" if !expanded && !held => Action::Toggle,
        _ => return None,
    })
}

fn reveal(list: &ListState, index: usize, expanded: bool) {
    let viewport = list.viewport_bounds();
    if let Some(row) = list.bounds_for_item(index) {
        if row.top() >= viewport.top() && row.top() + px(ROW_HEIGHT) <= viewport.bottom() {
            return;
        }
        if !expanded {
            list.scroll_to_reveal_item(index);
            return;
        }
    }
    // GPUI clears height hints on first layout and every width change. Anchor
    // unseen rows by index, and keep tall inline diffs aligned to their header.
    list.scroll_to(ListOffset {
        item_ix: index,
        offset_in_item: px(0.),
    });
}

pub(super) fn render(
    state: &State,
    scroll: &ListState,
    width: f32,
    height: f32,
    t: Theme,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let revision = match state.active_page() {
        Page::Commit { oid, .. } => oid.as_str(),
        _ => "",
    };
    let key = format!(
        "git-files:{}:{}:{}:{revision}",
        state.project_path(),
        state.version,
        state.active_handle().unwrap_or_default(),
    );
    let cursor = window.use_keyed_state(key, cx, |_, cx| Cursor {
        focus: cx.focus_handle().tab_stop(true),
        index: None,
    });
    let focus = cursor.read(cx).focus.clone();
    let focused = (focus.is_focused(window) && window.last_input_was_keyboard())
        .then(|| cursor.read(cx).current(scroll, state.active_files().len()));
    let rows = cursor.clone();
    let files = list(
        scroll.clone(),
        cx.processor(move |this, index: usize, _, cx| {
            let rows = rows.clone();
            file_row(
                &this.live_git,
                index,
                focused == Some(index),
                width,
                height,
                t,
                cx,
            )
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                rows.update(cx, |cursor, _| cursor.index = Some(index));
            })
            .into_any_element()
        }),
    );
    div()
        .id("git-file-list")
        .role(Role::List)
        .aria_label(t.tr("Changed files", "更改的文件"))
        .aria_description(navigation_hint(t))
        .track_focus(&focus)
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            let stroke = &event.keystroke;
            if window.default_prevented()
                || !focus.is_focused(window)
                || stroke.modifiers != Default::default()
                || crate::keys::is_ime_preedit(stroke)
                || this.page != crate::Page::Chat
                || this.pane != Some(crate::Pane::Git)
                || this.overlay.is_some()
                || this.layout.drawer
                || this.layout.tabs_menu
                || this.has_blocking_non_overlay_popup()
                || this.live_git.dialog.is_some()
                || this.live_git.repo_menu_open
                || this.live_git.encoding_menu_open
            {
                return;
            }
            let state = &mut this.live_git;
            let Some(scroll) = state.active_list().cloned() else {
                return;
            };
            let len = state.active_files().len();
            let index = cursor.read(cx).current(&scroll, len);
            let Some(action) = action(
                &stroke.key,
                index,
                len,
                scroll.viewport_bounds().size.height.as_f32(),
                state.active_expanded() == Some(index),
                event.is_held,
            ) else {
                return;
            };
            window.prevent_default();
            cx.stop_propagation();
            let next = match action {
                Action::Move(next) => next,
                Action::Toggle => {
                    if state.writing() {
                        return;
                    }
                    state.toggle_active_diff(index);
                    index
                }
            };
            cursor.update(cx, |cursor, _| cursor.index = Some(next));
            reveal(&scroll, next, state.active_expanded() == Some(next));
            cx.notify();
        }))
        .w_full()
        .flex_1()
        .min_h_0()
        .overflow_hidden()
        .child(files.size_full())
}

#[cfg(test)]
mod tests {
    use super::{Action::*, ROW_HEIGHT, action};

    #[test]
    fn file_navigation_stops_at_the_ends_and_rejects_stale_rows() {
        let step = |key, index, len| action(key, index, len, 300., false, false);
        assert_eq!(step("up", 0, 3), Some(Move(0)));
        assert_eq!(step("down", 2, 3), Some(Move(2)));
        assert_eq!(step("down", 0, 3), Some(Move(1)));
        assert_eq!(step("up", 2, 3), Some(Move(1)));
        assert_eq!(step("home", 9_000, 10_000), Some(Move(0)));
        assert_eq!(step("end", 0, 10_000), Some(Move(9_999)));
        assert_eq!(step("end", 0, 0), None);
        assert_eq!(step("enter", 3, 3), None);
    }

    #[test]
    fn file_navigation_pages_keep_one_row_of_overlap_even_in_a_short_pane() {
        let page = |key, index, rows| action(key, index, 12, ROW_HEIGHT * rows, false, false);
        assert_eq!(page("pagedown", 1, 5.5), Some(Move(5)));
        assert_eq!(page("pageup", 5, 5.5), Some(Move(1)));
        assert_eq!(page("pagedown", 10, 5.), Some(Move(11)));
        assert_eq!(page("pageup", 1, 5.), Some(Move(0)));
        assert_eq!(page("pagedown", 1, 0.5), Some(Move(2)));
    }

    #[test]
    fn file_navigation_only_toggles_on_explicit_disclosure_keys() {
        let press = |key, expanded| action(key, 0, 2, 300., expanded, false);
        for expanded in [true, false] {
            assert_eq!(press("enter", expanded), Some(Toggle));
            assert_eq!(press("down", expanded), Some(Move(1)));
            assert_eq!(press("space", expanded), None);
            assert_eq!(press("tab", expanded), None);
        }
        assert_eq!(press("left", false), None);
        assert_eq!(press("left", true), Some(Toggle));
        assert_eq!(press("right", false), Some(Toggle));
        assert_eq!(press("right", true), None);
        assert_eq!(action("enter", 0, 2, 300., false, true), None);
        assert_eq!(action("down", 0, 2, 300., false, true), Some(Move(1)));
    }
}
