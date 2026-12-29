use super::{Command, view::View};
use gpui::{App, Bounds, InputHandler, Pixels, Point, UTF16Selection, Window, point, px, size};
use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
};

// The DOM owns the document. The native input context only mirrors the
// current composition, with selection offsets in UTF-16 code units.
#[derive(Default)]
pub(super) struct Composition {
    bounds: Cell<Option<[f32; 4]>>,
    text: RefCell<String>,
    selection: Cell<(usize, usize)>,
}

impl Composition {
    pub(super) fn set_bounds(&self, bounds: Option<[f32; 4]>, view: &View) {
        self.bounds.set(bounds);
        if bounds.is_none() {
            self.cancel(view);
        }
    }

    pub(super) fn accepts_text(&self) -> bool {
        self.bounds.get().is_some()
    }

    pub(super) fn composing(&self) -> bool {
        !self.text.borrow().is_empty()
    }

    pub(super) fn clear(&self) {
        self.text.borrow_mut().clear();
        self.selection.set((0, 0));
    }

    pub(super) fn cancel(&self, view: &View) {
        if self.composing() {
            self.clear();
            view.send(Command::Ime {
                kind: "cancel".into(),
                text: String::new(),
            });
        }
    }

    pub(super) fn mark(&self, text: &str, selection: Option<Range<usize>>) {
        let n = text.encode_utf16().count();
        let range = selection
            .filter(|r| r.start <= r.end && r.end <= n)
            .unwrap_or(n..n);
        self.text.replace(text.to_owned());
        self.selection.set((range.start, range.end));
    }

    pub(super) fn range(&self) -> Range<usize> {
        let (start, end) = self.selection.get();
        start..end
    }

    pub(super) fn substring(&self, range: Range<usize>) -> Option<String> {
        let units = self.text.borrow().encode_utf16().collect::<Vec<_>>();
        String::from_utf16(units.get(range)?).ok()
    }
}

pub(super) struct Handler {
    view: Rc<View>,
    origin: Point<Pixels>,
}

impl Handler {
    pub(super) fn new(view: Rc<View>, origin: Point<Pixels>) -> Self {
        Self { view, origin }
    }

    fn active(&self, window: &Window) -> bool {
        self.view.has_focus(window)
            && self.view.ime.accepts_text()
            && self.view.picker.borrow().is_none()
    }
}

impl InputHandler for Handler {
    fn accepts_text_input(&mut self, window: &mut Window, _: &mut App) -> bool {
        self.active(window)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        window: &mut Window,
        _: &mut App,
    ) -> Option<UTF16Selection> {
        self.active(window).then(|| UTF16Selection {
            range: self.view.ime.range(),
            reversed: false,
        })
    }

    fn marked_text_range(&mut self, window: &mut Window, _: &mut App) -> Option<Range<usize>> {
        (self.active(window) && self.view.ime.composing())
            .then(|| 0..self.view.ime.text.borrow().encode_utf16().count())
    }

    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<String> {
        let result = self.view.ime.substring(range.clone())?;
        *adjusted = Some(range);
        Some(result)
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        _: &mut App,
    ) {
        if !self.active(window) {
            return;
        }
        if text.is_empty() {
            self.view.ime.cancel(&self.view);
        } else {
            self.view.ime.clear();
            self.view.send(Command::Ime {
                kind: "commit".into(),
                text: text.into(),
            });
        }
        window.notify_text_input_changed(&self.view.focus);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        window: &mut Window,
        _: &mut App,
    ) {
        if !self.active(window) {
            return;
        }
        if text.is_empty() {
            self.view.ime.cancel(&self.view);
        } else {
            self.view.ime.mark(text, selection);
            self.view.send(Command::Ime {
                kind: "update".into(),
                text: text.into(),
            });
        }
        window.notify_text_input_changed(&self.view.focus);
    }

    fn unmark_text(&mut self, window: &mut Window, _: &mut App) {
        if self.active(window) {
            self.view.ime.cancel(&self.view);
            window.notify_text_input_changed(&self.view.focus);
        }
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        window: &mut Window,
        _: &mut App,
    ) -> Option<Bounds<Pixels>> {
        if !self.active(window) {
            return None;
        }
        let [x, y, width, height] = self.view.ime.bounds.get()?;
        Some(Bounds::new(
            self.origin + point(px(x), px(y)),
            size(px(width.max(1.)), px(height.max(1.))),
        ))
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        window: &mut Window,
        _: &mut App,
    ) -> Option<usize> {
        self.active(window).then(|| self.view.ime.range().end)
    }
}
