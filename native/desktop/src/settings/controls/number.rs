//! Settings numeric editors share one policy for typing, presets and commit on blur.
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};

use gpui::{
    Anchor, App, Bounds, Context, Div, Entity, Focusable, FontWeight, MouseButton, MouseDownEvent,
    Pixels, ScrollHandle, Subscription, Window, anchored, canvas, deferred, div, point, prelude::*,
    px,
};
use gpui_component::input::{
    Enter, Escape, Input, InputEvent, InputState, MoveDown, MoveEnd, MoveHome, MoveUp,
};

use super::css_shadow;
use crate::{
    Workbench,
    settings::{InputCommit, Settings},
    ui::{Theme, col, icon, row, test_target},
};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum NumberField {
    Zoom,
    UiSize,
    TextSize,
    CodeSize,
    TerminalSize,
    StartedWorking,
    StartedReports,
    StartedUnarchived,
    BotConcurrent,
    WorkflowSteps,
    AutofixFailures,
}

#[derive(Clone, Copy)]
struct Spec {
    id: &'static str,
    min: u16,
    max: u16,
    presets: &'static [u16],
    default: Option<u16>,
    unit: &'static str,
}

impl NumberField {
    fn spec(self) -> Spec {
        use NumberField::*;
        // Keep menu order and units aligned with src/shared/number-field.ts.
        let (id, min, max, presets, default, unit): (_, _, _, &'static [u16], _, _) = match self {
            Zoom => (
                "settings-zoom",
                50,
                200,
                &[80, 90, 100, 110, 125, 150, 175, 200],
                Some(100),
                "%",
            ),
            UiSize => (
                "settings-ui-size",
                12,
                16,
                &[12, 13, 14, 15, 16],
                Some(13),
                "px",
            ),
            TextSize => (
                "settings-text-size",
                12,
                22,
                &[12, 13, 14, 15, 16, 17, 18, 20, 22],
                Some(15),
                "px",
            ),
            CodeSize => (
                "settings-code-size",
                10,
                20,
                &[10, 11, 12, 13, 14, 15, 16, 18, 20],
                Some(12),
                "px",
            ),
            TerminalSize => (
                "settings-terminal-size",
                9,
                24,
                &[10, 11, 12, 13, 14, 15, 16, 18, 20, 24],
                Some(13),
                "px",
            ),
            StartedWorking => ("started-working", 1, 100, &[1, 2, 3, 4, 5, 8, 10], None, ""),
            StartedReports => ("started-reports", 1, 100, &[1, 2, 3, 5, 10, 20], None, ""),
            StartedUnarchived => (
                "started-unarchived",
                1,
                100,
                &[5, 10, 20, 30, 50, 100],
                None,
                "",
            ),
            BotConcurrent => ("bots-max-concurrent", 1, 50, &[1, 2, 3, 5, 8, 10], None, ""),
            WorkflowSteps => ("wf-steps", 1, 12, &[1, 2, 3, 4, 6, 8, 10, 12], Some(6), ""),
            AutofixFailures => (
                "developer-autofix",
                1,
                20,
                &[1, 2, 3, 5, 10, 20],
                Some(3),
                "",
            ),
        };
        Spec {
            id,
            min,
            max,
            presets,
            default,
            unit,
        }
    }
}

fn display(value: Option<u16>) -> String {
    value.map(|v| v.to_string()).unwrap_or_default()
}

impl Spec {
    fn choices(self) -> impl Iterator<Item = Option<u16>> {
        self.default
            .is_none()
            .then_some(None)
            .into_iter()
            .chain(self.presets.iter().copied().map(Some))
    }

    fn range(self) -> String {
        let sep = if self.unit == "px" { " " } else { "" };
        format!("{}–{}{}{}", self.min, self.max, sep, self.unit)
    }

    fn digits(self, text: &str) -> &str {
        let trimmed = text.trim();
        if !self.unit.is_empty()
            && let Some((value, suffix)) =
                trimmed.split_at_checked(trimmed.len().saturating_sub(self.unit.len()))
            && suffix.eq_ignore_ascii_case(self.unit)
        {
            return value.trim_end();
        }
        trimmed
    }

    fn parse(self, text: &str) -> Result<Option<u16>, ()> {
        if text.trim().is_empty() {
            return Ok(None);
        }
        let digits = self.digits(text);
        if !digits.bytes().all(|c| c.is_ascii_digit()) {
            return Err(());
        }
        digits
            .parse::<u16>()
            .ok()
            .filter(|n| (self.min..=self.max).contains(n))
            .map(Some)
            .ok_or(())
    }

    // A prefix of a valid number stays neutral while typing, e.g. 1 then 12 then 125%.
    fn invalid_draft(self, text: &str) -> bool {
        if self.parse(text).is_ok() {
            return false;
        }
        let digits = self.digits(text);
        if digits.starts_with('0') || !digits.bytes().all(|c| c.is_ascii_digit()) {
            return true;
        }
        let Ok(mut low) = digits.parse::<u32>() else {
            return true;
        };
        let mut high = low;
        while low <= u32::from(self.max) {
            if high >= u32::from(self.min) {
                return false;
            }
            low *= 10;
            high = high * 10 + 9;
        }
        true
    }

    fn commit(
        self,
        current: Option<u16>,
        text: &str,
        composing: bool,
    ) -> (Option<u16>, InputCommit) {
        if composing {
            return (current, InputCommit::uncommitted());
        }
        let next = match self.parse(text) {
            Ok(None) if self.default.is_some() => current,
            Ok(value) => value,
            Err(()) => return (current, InputCommit::uncommitted()),
        };
        (
            next,
            InputCommit {
                changed: next != current,
                normalized: display(next) != text,
                uncommitted: false,
            },
        )
    }

    fn move_cursor(
        self,
        key: &str,
        open: bool,
        cursor: Option<usize>,
        value: Option<u16>,
    ) -> usize {
        let count = self.choices().count();
        if !open && let Some(index) = self.choices().position(|v| v == value) {
            return index;
        }
        let cursor = if open { cursor } else { None };
        match key {
            "home" => 0,
            "end" => count - 1,
            "up" => (cursor.unwrap_or(0) + count - 1) % count,
            _ => cursor.map_or(0, |i| (i + 1) % count),
        }
    }
}

type Change = Rc<dyn Fn(&mut Workbench, Option<u16>, &mut Window, &mut Context<Workbench>)>;

struct Editor {
    input: Entity<InputState>,
    _events: Subscription,
    value: Option<u16>,
    zh: bool,
    hint: bool,
    cursor: Option<usize>,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    scroll: ScrollHandle,
    change: Change,
}

#[derive(Default)]
pub(in crate::settings) struct Editors(RefCell<BTreeMap<NumberField, Editor>>);

impl Editors {
    pub(in crate::settings) fn focused(&self, window: &Window, cx: &App) -> Option<NumberField> {
        self.0.borrow().iter().find_map(|(field, editor)| {
            editor
                .input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
                .then_some(*field)
        })
    }

    pub(in crate::settings) fn is_composing(&self, window: &Window, cx: &App) -> bool {
        self.0.borrow().values().any(|editor| {
            let input = editor.input.read(cx);
            input.focus_handle(cx).is_focused(window) && input.is_composing()
        })
    }
}

impl NumberField {
    fn create(
        self,
        t: Theme,
        value: Option<u16>,
        change: Change,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> Editor {
        let spec = self.spec();
        let max_length = (spec.max.to_string().len() + spec.unit.len() + 2).max(5);
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(if spec.default.is_none() {
                    t.setting("numberField.noLimit")
                } else {
                    ""
                })
                .default_value(display(value))
                .validate(move |raw, _| raw.chars().count() <= max_length)
        });
        let events = cx.subscribe_in(
            &input,
            window,
            move |this, input, event: &InputEvent, window, cx| {
                if input.read(cx).is_composing() {
                    return;
                }
                match event {
                    InputEvent::Change => {
                        if let Some(editor) =
                            this.settings.number_fields.0.borrow_mut().get_mut(&self)
                        {
                            editor.hint = false;
                            editor.cursor = None;
                        }
                    }
                    InputEvent::Blur => {
                        self.submit(this, false, window, cx);
                    }
                    _ => {}
                }
                cx.notify();
            },
        );
        Editor {
            input,
            _events: events,
            value,
            zh: t.zh,
            change,
            hint: false,
            cursor: None,
            bounds: Default::default(),
            scroll: ScrollHandle::new(),
        }
    }

    pub(in crate::settings) fn cancel(
        self,
        settings: &mut Settings,
        window: &mut Window,
        cx: &mut App,
    ) {
        if settings.open_menu == Some(self.spec().id) {
            settings.open_menu = None;
            return;
        }
        if let Some(editor) = settings.number_fields.0.borrow_mut().get_mut(&self) {
            editor.hint = false;
            editor.input.update(cx, |input, cx| {
                input.set_value(display(editor.value), window, cx)
            });
        }
        settings.focus_active_nav(window, cx);
    }

    fn pick(
        self,
        this: &mut Workbench,
        next: Option<u16>,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) {
        let change = {
            let mut fields = this.settings.number_fields.0.borrow_mut();
            let Some(editor) = fields.get_mut(&self) else {
                return;
            };
            editor.hint = false;
            editor.cursor = None;
            let changed = editor.value != next;
            editor.value = next;
            editor
                .input
                .update(cx, |input, cx| input.set_value(display(next), window, cx));
            changed.then(|| editor.change.clone())
        };
        this.settings.open_menu = None;
        if let Some(change) = change {
            change(this, next, window, cx);
        }
        cx.notify();
    }

    pub(in crate::settings) fn flush(
        self,
        this: &mut Workbench,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> InputCommit {
        self.submit(this, true, window, cx)
    }

    fn submit(
        self,
        this: &mut Workbench,
        flushing: bool,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> InputCommit {
        let spec = self.spec();
        if this.settings.open_menu == Some(spec.id) {
            this.settings.open_menu = None;
        }
        let (next, outcome, change) = {
            let mut fields = this.settings.number_fields.0.borrow_mut();
            let Some(editor) = fields.get_mut(&self) else {
                return InputCommit::default();
            };
            let input = editor.input.read(cx);
            let text = input.value().to_string();
            let composing = input.is_composing();
            let (next, outcome) = spec.commit(editor.value, &text, composing);
            if composing {
                return outcome;
            }
            if outcome.uncommitted {
                editor.hint = true;
                // Window exit must still warn about an unfinished draft. A normal blur
                // reverts an invalid value and leaves the allowed range visible.
                if flushing {
                    return outcome;
                }
            }
            if outcome.normalized || outcome.uncommitted {
                editor
                    .input
                    .update(cx, |input, cx| input.set_value(display(next), window, cx));
            }
            editor.value = next;
            editor.cursor = None;
            (next, outcome, editor.change.clone())
        };
        if outcome.changed {
            change(this, next, window, cx);
        }
        outcome
    }

    fn key(
        self,
        this: &mut Workbench,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) {
        let spec = self.spec();
        if this.settings.number_fields.is_composing(window, cx) {
            return;
        }
        let open = this.settings.open_menu == Some(spec.id);
        match key {
            "escape" => self.cancel(&mut this.settings, window, cx),
            "enter" => {
                let index = this.settings.number_fields.0.borrow()[&self].cursor;
                if open && let Some(next) = index.and_then(|i| spec.choices().nth(i)) {
                    self.pick(this, next, window, cx);
                } else {
                    self.submit(this, false, window, cx);
                    this.settings.focus_active_nav(window, cx);
                }
            }
            _ => {
                let mut fields = this.settings.number_fields.0.borrow_mut();
                let editor = fields.get_mut(&self).expect("mounted number editor");
                let index = spec.move_cursor(key, open, editor.cursor, editor.value);
                editor.cursor = Some(index);
                editor.scroll.scroll_to_item(index);
                this.settings.open_menu = Some(spec.id);
                this.settings.host_picker_open = false;
            }
        }
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }

    pub(crate) fn render(
        self,
        this: &Workbench,
        label: &str,
        value: Option<u16>,
        window: &mut Window,
        cx: &mut Context<Workbench>,
        on_change: impl Fn(&mut Workbench, Option<u16>, &mut Window, &mut Context<Workbench>) + 'static,
    ) -> Div {
        let t = this.theme;
        let scale = t.ui_scale();
        let spec = self.spec();
        let open = this.settings.open_menu == Some(spec.id);
        let change: Change = Rc::new(on_change);
        let mut fields = this.settings.number_fields.0.borrow_mut();
        let editor = fields
            .entry(self)
            .or_insert_with(|| self.create(t, value, change.clone(), window, cx));
        editor.change = change;
        let input = &editor.input;
        if editor.value != value && !input.read(cx).is_composing() {
            editor.value = value;
            editor.hint = false;
            editor.cursor = None;
            input.update(cx, |input, cx| input.set_value(display(value), window, cx));
        }
        if editor.zh != t.zh && spec.default.is_none() {
            editor.zh = t.zh;
            input.update(cx, |input, cx| {
                input.set_placeholder(t.setting("numberField.noLimit"), window, cx)
            });
        }
        let focused = input.read(cx).focus_handle(cx).is_focused(window);
        let raw = input.read(cx).value().to_string();
        let invalid = !input.read(cx).is_composing() && spec.invalid_draft(&raw);
        let show_unit =
            !spec.unit.is_empty() && !raw.trim().is_empty() && spec.digits(&raw) == raw.trim();
        let bounds = editor.bounds.clone();
        let mut shadow = vec![
            css_shadow(
                0.,
                0.,
                t.c(if invalid {
                    "danger"
                } else {
                    "shell-line-strong"
                }),
            )
            .spread_radius(px(if invalid { 1. } else { 0.5 }))
            .inset(),
        ];
        if invalid || open || focused {
            shadow.push(
                css_shadow(
                    0.,
                    0.,
                    if invalid {
                        t.c("danger").opacity(0.16)
                    } else {
                        t.c("shell-accent-soft")
                    },
                )
                .spread_radius(px(3.)),
            );
        }
        let field =
            test_target(row(), &format!("{}-input", spec.id))
                .id((gpui::ElementId::from(spec.id), "control"))
                .relative()
                .aria_label(label.to_owned())
                .aria_expanded(open)
                .w_full()
                .min_w_0()
                .h(px(32. * scale))
                .pl(px(10.))
                .pr(px(3.))
                .rounded(px(8.))
                .shadow(shadow)
                .bg(t.c("shell-card"))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .capture_action(cx.listener(move |this, _: &MoveDown, window, cx| {
                    self.key(this, "down", window, cx)
                }))
                .capture_action(
                    cx.listener(move |this, _: &MoveUp, window, cx| {
                        self.key(this, "up", window, cx)
                    }),
                )
                .capture_action(cx.listener(move |this, _: &Escape, window, cx| {
                    self.key(this, "escape", window, cx)
                }))
                .capture_action(cx.listener(move |this, _: &Enter, window, cx| {
                    self.key(this, "enter", window, cx)
                }))
                .when(open, |el| {
                    el.capture_action(cx.listener(move |this, _: &MoveHome, window, cx| {
                        self.key(this, "home", window, cx)
                    }))
                    .capture_action(cx.listener(
                        move |this, _: &MoveEnd, window, cx| self.key(this, "end", window, cx),
                    ))
                })
                .child(
                    div().flex_1().min_w_0().child(
                        Input::new(input)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .px_0()
                            .py_0()
                            .w_full()
                            .text_size(px(t.ui))
                            .text_color(t.c(if invalid { "danger" } else { "shell-ink" })),
                    ),
                )
                .when(show_unit, |el| {
                    el.child(
                        row()
                            .absolute()
                            .left(px(10.))
                            .right(px(30.))
                            .overflow_hidden()
                            .gap(px(4.))
                            .text_size(px(t.ui))
                            .child(div().opacity(0.).child(raw))
                            .child(
                                div()
                                    .text_color(t.c(if invalid { "danger" } else { "shell-muted" }))
                                    .child(spec.unit),
                            ),
                    )
                })
                .child(
                    test_target(row(), &format!("{}-open", spec.id))
                        .id((gpui::ElementId::from(spec.id), "open"))
                        .role(gpui::Role::Button)
                        .aria_label(
                            t.setting("numberField.openOptions")
                                .replace("{{label}}", label),
                        )
                        .aria_expanded(open)
                        .size(px(24. * scale))
                        .flex_none()
                        .justify_center()
                        .cursor_pointer()
                        .rounded(px(5.))
                        .hover(|s| s.bg(t.c("shell-hover")))
                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let mut fields = this.settings.number_fields.0.borrow_mut();
                            let editor = fields.get_mut(&self).expect("mounted number editor");
                            if editor.input.read(cx).is_composing() {
                                return;
                            }
                            editor.input.read(cx).focus_handle(cx).focus(window, cx);
                            editor.cursor = spec.choices().position(|v| v == editor.value);
                            if let Some(i) = editor.cursor {
                                editor.scroll.scroll_to_item(i);
                            }
                            this.settings.host_picker_open = false;
                            this.settings.open_menu = (!open).then_some(spec.id);
                            cx.notify();
                        }))
                        .child(icon("ArrowDown01Icon", 14., t.c("shell-muted"))),
                )
                .child(
                    canvas(
                        move |rect, window, _| {
                            if bounds.replace(rect) != rect && open {
                                window.request_animation_frame();
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                );
        col()
            .min_w_0()
            .w(px(124. * scale))
            .child(field)
            .when(invalid || editor.hint, |el| {
                el.child(
                    test_target(div(), &format!("{}-invalid", spec.id))
                        .mt(px(4.))
                        .text_size(px(11. * scale))
                        .line_height(px(15. * scale))
                        .text_color(t.c("danger"))
                        .child(
                            t.setting("numberField.outOfRange")
                                .replace("{{range}}", &spec.range()),
                        ),
                )
            })
            .when(open, |el| el.child(self.menu(t, label, editor, window, cx)))
    }

    fn menu(
        self,
        t: Theme,
        label: &str,
        editor: &Editor,
        window: &Window,
        cx: &mut Context<Workbench>,
    ) -> Div {
        let spec = self.spec();
        let scale = t.ui_scale();
        let bounds = editor.bounds.get();
        let available =
            (window.viewport_size().height - bounds.bottom()).max(bounds.top()) - px(16.);
        let mut list = col()
            .id((gpui::ElementId::from(spec.id), "choices"))
            .role(gpui::Role::ListBox)
            .aria_label(label.to_owned())
            .overflow_y_scroll()
            .track_scroll(&editor.scroll);
        for (i, value) in spec.choices().enumerate() {
            let selected = value == editor.value;
            let title = match value {
                None => t.setting("numberField.noLimit").to_owned(),
                Some(n) if spec.unit.is_empty() => n.to_string(),
                Some(n) => format!("{n} {}", spec.unit),
            };
            list = list.child(
                test_target(row(), &format!("{}-preset-{i}", spec.id))
                    .id((spec.id, i))
                    .role(gpui::Role::ListBoxOption)
                    .aria_selected(selected)
                    .aria_label(title.clone())
                    .min_h(px(28. * scale))
                    .px(px(8.))
                    .gap(px(6.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .flex_none()
                    .text_size(px(t.ui))
                    .line_height(px(18. * scale))
                    .text_color(t.c("shell-ink"))
                    .when(selected, |el| {
                        el.bg(t.c("shell-select"))
                            .font_weight(crate::ui::text_medium(&title))
                    })
                    .when(!selected && editor.cursor == Some(i), |el| {
                        el.bg(t.c("shell-hover"))
                    })
                    .on_hover(cx.listener(move |this, over, _, cx| {
                        if *over
                            && let Some(editor) =
                                this.settings.number_fields.0.borrow_mut().get_mut(&self)
                        {
                            editor.cursor = Some(i);
                            cx.notify();
                        }
                    }))
                    .on_click(
                        cx.listener(move |this, _, window, cx| self.pick(this, value, window, cx)),
                    )
                    .child(div().min_w_0().truncate().child(title))
                    .when(spec.default == value, |el| {
                        el.justify_between().child(
                            div()
                                .text_size(px(11. * scale))
                                .text_color(t.c("shell-faint"))
                                .font_weight(FontWeight::NORMAL)
                                .child(t.setting("numberField.defaultBadge")),
                        )
                    }),
            );
        }
        let popup = col()
            .id((gpui::ElementId::from(spec.id), "menu"))
            .occlude()
            .w(bounds.size.width)
            .max_h(available.max(px(88.)))
            .p(px(4.))
            .rounded(px(10.))
            .bg(t.c("shell-card"))
            .shadow(super::menu_shadows(t))
            .on_any_mouse_down(|_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_mouse_down_out(cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                if !bounds.contains(&event.position) && this.settings.open_menu == Some(spec.id) {
                    this.settings.open_menu = None;
                    cx.notify();
                }
            }))
            .child(
                div()
                    .flex_none()
                    .px(px(8.))
                    .pt(px(5.))
                    .pb(px(4.))
                    .truncate()
                    .text_size(px(11. * scale))
                    .line_height(px(15. * scale))
                    .text_color(t.c("shell-faint"))
                    .child(
                        t.setting("numberField.typeRange")
                            .replace("{{min}}", &spec.min.to_string())
                            .replace("{{max}}", &spec.max.to_string()),
                    ),
            )
            .child(list);
        div().absolute().child(
            deferred(
                anchored()
                    .attach(bounds, Anchor::BottomLeft)
                    .anchor(Anchor::TopLeft)
                    .offset(point(px(0.), px(6.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(popup),
            )
            .with_priority(110),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::NumberField::*;

    #[test]
    fn number_field_presets_are_distinct_in_range_and_include_the_default() {
        for field in [
            Zoom,
            UiSize,
            TextSize,
            CodeSize,
            TerminalSize,
            StartedWorking,
            StartedReports,
            StartedUnarchived,
            BotConcurrent,
            WorkflowSteps,
            AutofixFailures,
        ] {
            let spec = field.spec();
            let choices = spec.choices().collect::<Vec<_>>();
            assert!((1..=10).contains(&choices.len()));
            assert!(choices.contains(&spec.default));
            assert!(choices.windows(2).all(|pair| pair[0] < pair[1]));
            for value in choices.into_iter().flatten() {
                assert!((spec.min..=spec.max).contains(&value));
            }
        }
    }

    #[test]
    fn number_field_parses_matching_units_and_partial_prefixes() {
        let zoom = Zoom.spec();
        assert_eq!(zoom.range(), "50–200%");
        assert_eq!(zoom.parse(" 125 % "), Ok(Some(125)));
        assert_eq!(zoom.parse("200%"), Ok(Some(200)));
        assert_eq!(zoom.parse("50px"), Err(()));
        for valid in ["", "1", "12", "125", "20", "50%"] {
            assert!(!zoom.invalid_draft(valid), "{valid}");
        }
        for invalid in ["0", "49", "201", "-1", "+125", "1.5", "a", "１２", "%"] {
            assert!(zoom.invalid_draft(invalid), "{invalid}");
        }
        let text = TextSize.spec();
        assert_eq!(text.range(), "12–22 px");
        assert_eq!(text.parse("19 PX"), Ok(Some(19)));
        assert_eq!(text.parse("19%"), Err(()));
        assert!(!text.invalid_draft("2"));
        assert!(text.invalid_draft("3"));
    }

    #[test]
    fn number_field_started_limits_preserve_ime_and_uncommitted_drafts() {
        for field in [StartedWorking, StartedReports, StartedUnarchived] {
            let spec = field.spec();
            assert_eq!(spec.parse(""), Ok(None));
            assert_eq!(spec.parse("  "), Ok(None));
            assert_eq!(spec.parse("1"), Ok(Some(1)));
            assert_eq!(spec.parse("100"), Ok(Some(100)));
            assert!(spec.parse("0").is_err());
            assert!(spec.parse("101").is_err());
            assert!(spec.parse("12a").is_err());

            let (next, outcome) = spec.commit(Some(4), "12", true);
            assert_eq!(next, Some(4));
            assert!(!outcome.changed && outcome.uncommitted);
            let (next, outcome) = spec.commit(Some(4), "0", false);
            assert_eq!(next, Some(4));
            assert!(!outcome.changed && outcome.uncommitted);
            let (next, outcome) = spec.commit(Some(4), " 8 ", false);
            assert_eq!(next, Some(8));
            assert!(outcome.changed && outcome.normalized && !outcome.uncommitted);
            let (next, outcome) = spec.commit(next, "   ", false);
            assert_eq!(next, None);
            assert!(outcome.changed && !outcome.uncommitted);
        }
    }

    #[test]
    fn number_field_unlimited_is_distinct_from_invalid_or_finite_bot_caps() {
        let spec = BotConcurrent.spec();
        assert_eq!(spec.parse("  "), Ok(None));
        assert_eq!(spec.parse("01"), Ok(Some(1)));
        assert_eq!(spec.parse("50"), Ok(Some(50)));
        for bad in ["-1", "+1", "0", "51", "1.5", "12x", "501"] {
            assert!(spec.parse(bad).is_err(), "{bad}");
        }
        assert_eq!(spec.choices().next(), Some(None));
        assert_eq!(spec.commit(Some(12), "", false).0, None);
    }

    #[test]
    fn number_field_autofix_rejects_fractional_signed_and_out_of_range_counts() {
        let spec = AutofixFailures.spec();
        for invalid in ["0", "21", "-1", "+1", "1.1", "a", "３"] {
            assert_eq!(spec.parse(invalid), Err(()), "{invalid}");
        }
        assert_eq!(spec.parse("  "), Ok(None));
        assert_eq!(spec.parse("1"), Ok(Some(1)));
        assert_eq!(spec.parse("03"), Ok(Some(3)));
        assert_eq!(spec.parse("20"), Ok(Some(20)));
        let (next, outcome) = spec.commit(Some(3), "", false);
        assert_eq!(next, Some(3));
        assert!(outcome.normalized && !outcome.changed && !outcome.uncommitted);
    }

    #[test]
    fn number_field_cursor_opens_on_the_committed_preset_then_wraps() {
        let spec = WorkflowSteps.spec();
        assert_eq!(spec.move_cursor("down", false, None, Some(6)), 4);
        assert_eq!(spec.move_cursor("down", false, Some(2), Some(7)), 0);
        assert_eq!(spec.move_cursor("up", false, None, Some(7)), 7);
        assert_eq!(spec.move_cursor("down", true, Some(7), Some(7)), 0);
        assert_eq!(spec.move_cursor("up", true, Some(0), Some(7)), 7);
        assert_eq!(spec.move_cursor("home", true, Some(3), Some(7)), 0);
        assert_eq!(spec.move_cursor("end", true, Some(3), Some(7)), 7);
    }
}
