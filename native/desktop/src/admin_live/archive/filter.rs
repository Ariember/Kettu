use super::{Facet, Library, Search};
use crate::{
    Workbench,
    ui::{Theme, col, icon, row},
};
use gpui::{
    Anchor, AppContext as _, Context, Div, FocusHandle, KeyDownEvent, Role, ScrollHandle, Window,
    anchored, deferred, div, point, prelude::*, px,
};
use gpui_component::input::{Input, InputEvent, InputState};

const PROJECT: &str = "archive-project-select";
const AGENT: &str = "archive-agent-select";

pub(super) struct Picker {
    id: &'static str,
    focus: FocusHandle,
    previous: Option<FocusHandle>,
    search: Option<Search>,
    cursor: usize,
    scroll: ScrollHandle,
}

fn options(lib: &Library, project: bool) -> (&[Facet], usize) {
    if project {
        (&lib.catalog.projects, lib.project)
    } else {
        (&lib.catalog.agents, lib.agent)
    }
}

fn facet_label(t: Theme, project: bool, facet: &Facet) -> String {
    if project {
        return super::view::project_name(t, &facet.label).to_owned();
    }
    match facet.label.as_str() {
        "codex" => "Codex".into(),
        "claude" | "claude-code" => "Claude Code".into(),
        "opencode" => "OpenCode".into(),
        "antigravity" => "Antigravity".into(),
        "devin" => "Devin".into(),
        "kiro" => "Kiro".into(),
        "trae" => "TRAE".into(),
        _ => facet.label.clone(),
    }
}

pub(super) fn selected(lib: &Library, t: Theme, project: bool) -> Option<String> {
    let (rows, key) = options(lib, project);
    if key == 0 {
        return None;
    }
    rows.iter()
        .find(|f| f.key == key)
        .map(|f| facet_label(t, project, f))
        .or_else(|| {
            if project {
                lib.project_label.clone()
            } else {
                lib.agent_label.clone()
            }
        })
}

impl Workbench {
    fn open_archive_filter(&mut self, project: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.archive_project_busy() || self.live_admin.library.dirty {
            return;
        }
        let id = if project { PROJECT } else { AGENT };
        if self.settings.open_menu == Some(id) {
            self.close_archive_filter(window, cx);
            return;
        }
        let (rows, current) = options(&self.live_admin.library, project);
        let cursor = rows
            .iter()
            .position(|f| f.key == current)
            .map_or(0, |i| i + 1);
        let focus = cx.focus_handle();
        let previous = window.focused(cx);
        let search = if project && rows.len() > 1 {
            let prompt = self.theme.setting("archived.findProject");
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(prompt));
            let subscription =
                cx.subscribe_in(&input, window, |this, input, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change)
                        && let Some(picker) = &mut this.live_admin.library.picker
                        && picker.search.as_ref().is_some_and(|s| &s.input == input)
                    {
                        picker.cursor = 0;
                        picker.scroll.scroll_to_item(0);
                        cx.notify();
                    }
                });
            input.update(cx, |state, cx| state.focus(window, cx));
            Some(Search {
                input,
                _subscription: subscription,
            })
        } else {
            focus.focus(window, cx);
            None
        };
        let scroll = ScrollHandle::new();
        scroll.scroll_to_item(cursor);
        self.live_admin.library.picker = Some(Picker {
            id,
            focus,
            previous,
            search,
            cursor,
            scroll,
        });
        self.settings.open_menu = Some(id);
        cx.notify();
    }

    pub(super) fn close_archive_filter(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !matches!(self.settings.open_menu, Some(PROJECT | AGENT)) {
            return false;
        }
        if let Some(picker) = &self.live_admin.library.picker
            && picker
                .search
                .as_ref()
                .is_some_and(|s| s.input.read(cx).is_composing())
        {
            return true;
        }
        self.settings.open_menu = None;
        if let Some(picker) = self.live_admin.library.picker.take()
            && let Some(focus) = picker.previous
        {
            focus.focus(window, cx);
        }
        cx.notify();
        true
    }

    fn pick_archive_filter(
        &mut self,
        project: bool,
        key: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = if project { PROJECT } else { AGENT };
        if self.settings.open_menu != Some(id) {
            return;
        }
        let (options, _) = options(&self.live_admin.library, project);
        let label = options
            .iter()
            .find(|f| f.key == key)
            .map(|f| facet_label(self.theme, project, f));
        if key != 0 && label.is_none() {
            return;
        }
        self.close_archive_filter(window, cx);
        if project {
            self.live_admin.library.project_label = label;
        } else {
            self.live_admin.library.agent_label = label;
        }
        self.set_archive_filter(project, key, cx);
    }
}

pub(super) fn trigger(this: &Workbench, project: bool, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let lib = &this.live_admin.library;
    let id = if project { PROJECT } else { AGENT };
    let open = this.settings.open_menu == Some(id);
    let label = t.setting(if project {
        "archived.project"
    } else {
        "archived.agent"
    });
    let selected = selected(lib, t, project);
    let active = selected.is_some();
    let title = selected.map_or_else(
        || label.to_owned(),
        |selected| format!("{label}: {selected}"),
    );
    let aria = t.setting(if project {
        "archived.filterProject"
    } else {
        "archived.filterAgent"
    });
    let button = row()
        .id(id)
        .role(Role::Button)
        .aria_label(aria)
        .aria_expanded(open)
        .h(px(32.))
        .px(px(10.))
        .gap(px(6.))
        .rounded(px(8.))
        .border_1()
        .border_color(t.c("border-default"))
        .bg(t.c("shell-card"))
        .text_color(t.c("shell-muted"))
        .text_size(px(t.ui))
        .focusable()
        .tab_stop(true)
        .cursor_pointer()
        .hover(|s| s.bg(t.c("bg-hover")))
        .when(active, |el| {
            el.bg(t.c("control-on-tint")).text_color(t.c("control-on"))
        })
        .on_click(
            cx.listener(move |this, _, window, cx| this.open_archive_filter(project, window, cx)),
        )
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            if matches!(event.keystroke.key.as_str(), "up" | "down") && !open {
                this.open_archive_filter(project, window, cx);
                window.prevent_default();
                cx.stop_propagation();
            }
        }))
        .child(div().max_w(px(152.)).truncate().child(title))
        .child(icon("ArrowDown01Icon", 12., t.c("shell-muted")));
    let field = div().relative().child(button);
    let Some(picker) = lib.picker.as_ref().filter(|p| open && p.id == id) else {
        return field;
    };
    let (options, current) = options(lib, project);
    let query = picker
        .search
        .as_ref()
        .map(|s| s.input.read(cx).value().trim().to_lowercase())
        .unwrap_or_default();
    let mut values = Vec::new();
    if query.is_empty() {
        let all = t.setting(if project {
            "archived.allProjects"
        } else {
            "archived.allAgents"
        });
        values.push((
            0,
            all.to_owned(),
            options.iter().map(|x| x.count).sum::<usize>(),
            None,
        ));
    }
    for option in options {
        let name = facet_label(t, project, option);
        if name.to_lowercase().contains(&query) {
            let glyph = if project {
                "Folder01Icon"
            } else {
                crate::host::live::mark(&option.label)
            };
            values.push((option.key, name, option.count, Some(glyph)));
        }
    }
    let count = values.len();
    let cursor = picker.cursor.min(count.saturating_sub(1));
    let highlighted = values.get(cursor).map(|v| v.0);
    let mut list = col()
        .id("archive-filter-items")
        .role(Role::ListBox)
        .aria_label(aria)
        .max_h(px(280.))
        .overflow_y_scroll()
        .track_scroll(&picker.scroll);
    for (idx, (key, name, total, glyph)) in values.into_iter().enumerate() {
        let checked = key == current;
        list = list.child(
            row()
                .id((id, idx))
                .role(Role::ListBoxOption)
                .aria_selected(checked)
                .aria_label(name.clone())
                .flex_shrink_0()
                .min_w_0()
                .h(px(32.))
                .rounded(px(6.))
                .gap(px(7.))
                .px(px(8.))
                .cursor_pointer()
                .text_size(px(t.ui))
                .text_color(t.c("shell-ink"))
                .when(idx == cursor, |el| el.bg(t.c("shell-select")))
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.pick_archive_filter(project, key, window, cx)
                }))
                .child(div().size(px(14.)).when(checked, |el| {
                    el.child(icon("Tick02Icon", 14., t.c("control-on")))
                }))
                .when_some(glyph, |el, g| el.child(icon(g, 14., t.c("shell-muted"))))
                .child(div().flex_1().min_w_0().truncate().child(name))
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-muted"))
                        .child(total.to_string()),
                ),
        );
    }
    if count == 0 {
        list = list.child(
            div()
                .p(px(10.))
                .text_color(t.c("shell-muted"))
                .child(t.setting("archived.noProjectMatch")),
        );
    }
    let popup = col()
        .id("archive-filter-popup")
        .occlude()
        .track_focus(&picker.focus)
        .w(px(268.))
        .p(px(6.))
        .gap(px(6.))
        .rounded(px(10.))
        .bg(t.c("popover"))
        .shadow(crate::ui::elevated_card_shadow(t, t.c("shell-line-strong")))
        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
        .on_mouse_down_out(cx.listener(move |this, _, _, cx| {
            if this.settings.open_menu == Some(id) {
                this.settings.open_menu = None;
                this.live_admin.library.picker = None;
                cx.notify();
            }
        }))
        .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            let Some(picker) = &mut this.live_admin.library.picker else {
                return;
            };
            if picker
                .search
                .as_ref()
                .is_some_and(|s| s.input.read(cx).is_composing())
            {
                return;
            }
            match event.keystroke.key.as_str() {
                "up" | "down" if count > 0 => {
                    picker.cursor = if event.keystroke.key == "up" {
                        (cursor + count - 1) % count
                    } else {
                        (cursor + 1) % count
                    };
                    picker.scroll.scroll_to_item(picker.cursor);
                }
                "enter" if highlighted.is_some() => {
                    this.pick_archive_filter(project, highlighted.unwrap_or_default(), window, cx)
                }
                "escape" => {
                    this.close_archive_filter(window, cx);
                }
                _ => return,
            }
            window.prevent_default();
            cx.stop_propagation();
            cx.notify();
        }))
        .when_some(picker.search.as_ref(), |el, search| {
            el.child(
                row()
                    .h(px(36.))
                    .px(px(8.))
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(t.c("border-subtle"))
                    .child(icon("Search01Icon", 14., t.c("shell-muted")))
                    .child(
                        Input::new(&search.input)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .w_full(),
                    ),
            )
        })
        .child(list);
    field.child(
        div().absolute().left_0().bottom_0().child(
            deferred(
                anchored()
                    .anchor(Anchor::TopLeft)
                    .offset(point(px(0.), px(6.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(popup),
            )
            .with_priority(115),
        ),
    )
}
