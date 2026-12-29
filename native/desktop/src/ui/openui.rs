//! Shared presentation settings for assistant replies and native tool fields.
use super::Theme;
use gpui::{App, Entity, Hsla};
use gpui_intelligent_ui::{AnswerBlock, Language, Palette, ViewOptions};

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Appearance {
    pub language: Language,
    colors: [Hsla; 16],
    size: f32,
    reduce_motion: bool,
    read_only: bool,
}

impl Appearance {
    pub fn new(t: Theme, read_only: bool) -> Self {
        Self {
            language: if t.zh {
                Language::Chinese
            } else {
                Language::English
            },
            colors: colors(t),
            size: t.ui,
            reduce_motion: t.reduce_motion,
            read_only,
        }
    }

    pub fn apply(self, answer: &Entity<AnswerBlock>, cx: &mut App) {
        // At 50% zoom a 10px desktop theme needs a 5px effective size.
        // The library's minimum base size is 8px, independently of scale.
        let base = self.size.max(8.);
        let options = ViewOptions {
            language: self.language,
            palette: Some(palette(self.colors)),
            font_size: base,
            scale: self.size / base,
            reduce_motion: self.reduce_motion,
            read_only: self.read_only,
            ..Default::default()
        };
        answer
            .update(cx, |answer, cx| answer.set_options(options, cx))
            .expect("desktop theme uses a supported OpenUI font size");
    }
}

pub(crate) fn palette_for(t: Theme) -> Palette {
    palette(colors(t))
}

fn colors(t: Theme) -> [Hsla; 16] {
    [
        "thread-card",
        "text-primary",
        "text-secondary",
        "text-tertiary",
        "bg-subtle",
        "border-default",
        "control-on",
        "success",
        "warning",
        "danger",
        "series-1",
        "series-2",
        "series-3",
        "series-4",
        "series-5",
        "series-6",
    ]
    .map(|role| t.c(role))
}

fn palette(colors: [Hsla; 16]) -> Palette {
    let [
        canvas,
        ink,
        muted,
        faint,
        surface,
        border,
        info,
        success,
        warning,
        danger,
        a,
        b,
        c,
        d,
        e,
        f,
    ] = colors;
    Palette {
        canvas,
        ink,
        muted,
        faint,
        surface,
        border,
        info,
        success,
        warning,
        danger,
        purple: b,
        pink: e,
        chart: [a, b, c, d, e, f],
    }
}
