//! Built-in appearance helpers and rasterized agent mark cache.
use super::*;
use crate::settings::sounds::Scenario;
use crate::ui::agents;
use gpui::{Div, HighlightStyle, Hsla, RenderImage};
use gpui_component::highlighter::HighlightTheme;
use std::{
    cell::{Cell, RefCell},
    sync::Arc,
};

thread_local! {
    static DARK: Cell<bool> = const { Cell::new(false) };
    static AGENTS: RefCell<[agents::Cache; 2]> = RefCell::new(Default::default());
}

pub(crate) use radius as length;

pub(crate) fn color(_name: &str, _dark: bool) -> Option<u32> {
    None
}

pub(crate) fn custom() -> bool {
    false
}

pub(crate) fn heading() -> Option<&'static str> {
    None
}

pub(crate) fn ui_icon(_name: &str) -> Option<Arc<RenderImage>> {
    None
}

pub(crate) fn agent_icon(name: &'static str, size: f32) -> Option<gpui::ImageSource> {
    let mark = agents::by_glyph(name)?;
    let dark = DARK.get();
    AGENTS.with_borrow(|caches| Some(caches[usize::from(dark)].source(mark, size, dark)))
}

pub(crate) fn file_icon(_path: &str, _folder: bool, _open: bool) -> Option<Arc<RenderImage>> {
    None
}

pub(crate) fn radius(_name: &str, fallback: f32) -> f32 {
    fallback
}

pub(crate) fn protected<R>(build: impl FnOnce() -> R) -> R {
    build()
}

pub(crate) fn always_protected<R>(build: impl FnOnce() -> R) -> R {
    build()
}

pub(crate) fn secure_dialog(build: impl FnOnce() -> Option<Div>) -> Option<Div> {
    build()
}

pub(crate) fn syntax_color(t: Theme, _key: &str, fallback: &str) -> Hsla {
    t.c(fallback)
}

pub(crate) fn syntax_style(_t: Theme, _key: &str) -> Option<HighlightStyle> {
    None
}

pub(crate) fn apply_syntax(_t: Theme, _highlight: &mut Arc<HighlightTheme>) {}

impl Settings {
    #[cfg(windows)]
    pub(crate) fn theme_app(&self, _dark: bool) -> Option<Arc<image::RgbaImage>> {
        None
    }

    pub(crate) fn theme_tray(&self, _dark: bool) -> Option<Arc<image::RgbaImage>> {
        None
    }

    pub(crate) fn theme_sound(&self, _scenario: Scenario) -> Option<Arc<[u8]>> {
        None
    }

    pub(super) fn themed_font_family(&self, _key: &str) -> Option<&'static str> {
        None
    }

    pub(crate) fn sync_theme_mode(&self, dark: bool) {
        DARK.set(dark);
    }
}
