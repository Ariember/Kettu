use std::f32::consts::PI;

use gpui::{
    BoxShadow, Div, ElementId, FontWeight, Hsla, LineCap, LineJoin, Path, PathBuilder, PathStyle,
    Pixels, Point, Rgba, SharedString, Stateful, StrokeOptions, div, point, prelude::*, px,
};

use crate::{
    Workbench,
    session::{ExampleArtifact, Session},
    ui::{Theme, col, icon, row},
};

pub(crate) fn px_val(p: Pixels) -> f32 {
    p / px(1.0)
}

pub(crate) fn mix(base: Hsla, over: Hsla, ratio: f32) -> Hsla {
    let r = ratio.clamp(0.0, 1.0);
    let a = Rgba::from(base);
    let b = Rgba::from(over);
    // CSS color-mix(in srgb) interpolates premultiplied channels, as in assets.mjs.
    let left = a.a * (1.0 - r);
    let right = b.a * r;
    let alpha = left + right;
    if alpha == 0.0 {
        return black_alpha(0.0);
    }
    Hsla::from(Rgba {
        r: (a.r * left + b.r * right) / alpha,
        g: (a.g * left + b.g * right) / alpha,
        b: (a.b * left + b.b * right) / alpha,
        a: alpha,
    })
}

fn black_alpha(a: f32) -> Hsla {
    Hsla {
        h: 0.0,
        s: 0.0,
        l: 0.0,
        a,
    }
}

pub(crate) fn card_shadow(t: Theme) -> Vec<BoxShadow> {
    let a = if t.dark { 0.36 } else { 0.06 };
    vec![BoxShadow::new(px(0.0), px(1.0), black_alpha(a)).blur_radius(px(2.0))]
}

pub(crate) fn artifact_card_shadow(t: Theme, hovered: bool) -> Vec<BoxShadow> {
    // GPUI uses Gaussian sigma, half the CSS box-shadow blur radius.
    let (near, far) = match (t.dark, hovered) {
        (false, false) => (0.05, 0.06),
        (false, true) => (0.06, 0.09),
        (true, false) => (0.40, 0.30),
        (true, true) => (0.45, 0.40),
    };
    let (offset, sigma) = if hovered { (16., 18.) } else { (12., 16.) };
    vec![
        BoxShadow::new(px(0.), px(1.), black_alpha(near)).blur_radius(px(1.)),
        BoxShadow::new(px(0.), px(offset), black_alpha(far)).blur_radius(px(sigma)),
    ]
}

pub(crate) fn artifact_page_lift_shadow(t: Theme) -> Vec<BoxShadow> {
    let (near, far, edge) = if t.dark {
        (0.40, 0.70, gpui::white().opacity(0.16))
    } else {
        (0.06, 0.18, black_alpha(0.10))
    };
    vec![
        BoxShadow::new(px(0.), px(0.), edge).spread_radius(px(0.5)),
        BoxShadow::new(px(0.), px(2.), black_alpha(near))
            .blur_radius(px(2.))
            .spread_radius(px(if t.dark { 0. } else { -1. })),
        BoxShadow::new(px(0.), px(if t.dark { 12. } else { 10. }), black_alpha(far))
            .blur_radius(px(if t.dark { 12. } else { 11. }))
            .spread_radius(px(-8.0)),
    ]
}

pub(crate) fn thumb_shadow(t: Theme) -> Vec<BoxShadow> {
    let a = if t.dark { 0.35 } else { 0.08 };
    vec![BoxShadow::new(px(0.0), px(1.0), black_alpha(a)).blur_radius(px(2.0))]
}

pub(crate) fn surface_card(t: Theme) -> Div {
    col()
        .rounded(px(12.0))
        .border_1()
        .border_color(t.c("border-subtle"))
        .bg(t.c("bg-surface"))
        .shadow(card_shadow(t))
}

pub(crate) fn seg_track(t: Theme) -> Div {
    row()
        .p(px(2.0))
        .gap(px(2.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(t.c("segment-track-border"))
        .bg(t.c("segment-track"))
}

pub(crate) fn seg_btn(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    badge: Option<usize>,
    active: bool,
    t: Theme,
) -> Stateful<Div> {
    row()
        .id(id)
        .h(px(24.0))
        .px(px(9.5))
        .gap(px(5.0))
        .rounded(px(6.0))
        .cursor_pointer()
        .text_size(px(12.0))
        .line_height(px(16.0))
        .font_weight(if active {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        })
        .text_color(if active {
            t.c("segment-text-active")
        } else {
            t.c("segment-text")
        })
        .when(active, |el| {
            el.bg(t.c("segment-thumb"))
                .border_1()
                .border_color(t.c("segment-thumb-border"))
                .shadow(thumb_shadow(t))
        })
        .when(!active, |el| {
            el.hover(|s| s.text_color(t.c("segment-text-hover")))
        })
        .child(label.into())
        .when_some(badge, |el, count| {
            el.child(
                row()
                    .justify_center()
                    .min_w(px(16.0))
                    .h(px(16.0))
                    .px(px(4.5))
                    .rounded(px(999.0))
                    .bg(if count > 0 {
                        t.c("attention-dot")
                    } else {
                        t.c("bg-subtle")
                    })
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if count > 0 {
                        t.c("on-fill")
                    } else {
                        t.c("text-tertiary")
                    })
                    .child(count.to_string()),
            )
        })
}

pub(crate) fn chip_btn(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    t: Theme,
) -> Stateful<Div> {
    row()
        .id(id)
        .h(px(26.0))
        .px(px(9.5))
        .gap(px(5.0))
        .rounded(px(999.0))
        .border_1()
        .cursor_pointer()
        .text_size(px(12.0))
        .font_weight(if active {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        })
        .border_color(if active {
            t.c("border-strong")
        } else {
            t.c("border-subtle")
        })
        .bg(if active {
            t.c("bg-selected")
        } else {
            t.c("bg-surface")
        })
        .text_color(if active {
            t.c("text-primary")
        } else {
            t.c("text-secondary")
        })
        .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
        .child(label.into())
}

pub(crate) fn action_btn(
    id: impl Into<ElementId>,
    icon_name: Option<&'static str>,
    label: impl Into<SharedString>,
    primary: bool,
    t: Theme,
) -> Stateful<Div> {
    let fg = if primary {
        t.c("primary-foreground")
    } else {
        t.c("text-primary")
    };
    row()
        .id(id)
        .h(px(28.0))
        .px(px(10.0))
        .gap(px(5.5))
        .rounded(px(7.0))
        .cursor_pointer()
        .text_size(px(12.5))
        .line_height(px(18.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .when(primary, |el| {
            el.bg(t.c("primary-from"))
                .hover(|s| s.bg(t.c("primary-hover-from")))
        })
        .when(!primary, |el| {
            el.border_1()
                .border_color(t.c("border-default"))
                .bg(t.c("bg-surface"))
                .hover(|s| s.bg(t.c("bg-hover")))
        })
        .when_some(icon_name, |el, ic| el.child(icon(ic, 14.0, fg)))
        .child(label.into())
}

pub(crate) fn stroke_arc_path(
    center: Point<Pixels>,
    radius: f32,
    start_angle: f32,
    sweep_angle: f32,
    stroke_width: f32,
    cap: LineCap,
) -> Option<Path> {
    if radius <= 0.5 || sweep_angle.abs() < 0.002 {
        return None;
    }
    let clamped_sweep = sweep_angle.clamp(-2.0 * PI + 0.001, 2.0 * PI - 0.001);
    let steps = ((clamped_sweep.abs() / 0.1).ceil() as usize).clamp(4, 72);
    let cx_px = px_val(center.x);
    let cy_px = px_val(center.y);
    let mut builder =
        PathBuilder::stroke(px(stroke_width)).with_style(PathStyle::Stroke(StrokeOptions {
            line_width: stroke_width,
            line_cap: cap,
            line_join: LineJoin::Round,
            miter_limit: 4.0,
        }));
    for i in 0..=steps {
        let frac = i as f32 / steps as f32;
        let angle = start_angle + clamped_sweep * frac;
        let pt = point(
            px(cx_px + radius * angle.cos()),
            px(cy_px + radius * angle.sin()),
        );
        if i == 0 {
            builder.move_to(pt);
        } else {
            builder.line_to(pt);
        }
    }
    builder.build().ok()
}

pub(crate) fn agent_display_name(mark: &str) -> &'static str {
    match mark {
        crate::session::FAKE_AGENT => "Fake",
        "ClaudeMark" => "Claude Code",
        "CodexMark" => "Codex",
        "OpenCodeMark" => "OpenCode",
        _ => "Agent",
    }
}

pub(crate) fn status_dot(color: Hsla, size_px: f32) -> Div {
    div()
        .flex_none()
        .w(px(size_px))
        .h(px(size_px))
        .rounded(px(999.0))
        .bg(color)
}

pub(crate) fn kbd_cap(label: &'static str, t: Theme) -> Div {
    row()
        .flex_none()
        .justify_center()
        .px(px(4.5))
        .py(px(1.0))
        .rounded(px(4.0))
        .bg(t.c("bg-hover"))
        .text_size(px(10.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("text-tertiary"))
        .child(label)
}

pub(crate) fn kettu_checkbox(checked: bool, t: Theme) -> Div {
    row()
        .flex_none()
        .justify_center()
        .w(px(16.0))
        .h(px(16.0))
        .rounded(px(4.5))
        .border_1()
        .border_color(if checked {
            t.c("control-on")
        } else {
            t.c("border-strong")
        })
        .bg(if checked {
            t.c("control-on")
        } else {
            t.c("bg-surface")
        })
        .when(checked, |el| {
            el.child(icon("Tick02Icon", 11.0, t.c("on-fill")))
        })
}

pub(crate) fn kettu_switch(
    id: impl Into<ElementId>,
    on: bool,
    scale: f32,
    t: Theme,
) -> Stateful<Div> {
    // Chromium snaps the transparent 2px track border down to whole device pixels.
    let inset = (2. * scale).floor() / scale;
    row()
        .id(id)
        .role(gpui::Role::Switch)
        .aria_toggled(on.into())
        .focusable()
        .tab_stop(true)
        .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
        .flex_none()
        .w(px(32.0))
        .h(px(20.0))
        .px(px(inset))
        .rounded(px(6.0))
        .cursor_pointer()
        .bg(if on {
            t.c("shell-switch-on")
        } else {
            t.c("switch-off")
        })
        .when(on, |el| el.justify_end())
        .when(!on, |el| el.justify_start())
        .child(
            div()
                .size(px(20. - 2. * inset))
                .rounded(px(4.5))
                .bg(t.c("switch-thumb"))
                .shadow(vec![
                    BoxShadow::new(px(0.), px(1.), black_alpha(0.22)).blur_radius(px(1.5)),
                ]),
        )
}

pub(crate) fn pill_badge(label: impl Into<SharedString>, bg: Hsla, fg: Hsla) -> Div {
    row()
        .flex_none()
        .h(px(20.0))
        .px(px(7.0))
        .rounded(px(999.0))
        .bg(bg)
        .text_size(px(11.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .child(label.into())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum BotPalette {
    #[default]
    Fox,
    Slate,
    Sage,
    Indigo,
    Amber,
    Rose,
    Cyan,
    Plum,
}

impl BotPalette {
    pub(crate) const ALL: [Self; 8] = [
        Self::Fox,
        Self::Slate,
        Self::Sage,
        Self::Indigo,
        Self::Amber,
        Self::Rose,
        Self::Cyan,
        Self::Plum,
    ];

    pub(crate) fn colors(self, t: Theme) -> (Hsla, Hsla) {
        match self {
            Self::Fox => (t.c("bot-avatar-fox-bg"), t.c("bot-avatar-fox-fg")),
            Self::Slate => (t.c("bot-avatar-slate-bg"), t.c("bot-avatar-slate-fg")),
            Self::Sage => (t.c("bot-avatar-sage-bg"), t.c("bot-avatar-sage-fg")),
            Self::Indigo => (t.c("bot-avatar-indigo-bg"), t.c("bot-avatar-indigo-fg")),
            Self::Amber => (t.c("bot-avatar-amber-bg"), t.c("bot-avatar-amber-fg")),
            Self::Rose => (t.c("bot-avatar-rose-bg"), t.c("bot-avatar-rose-fg")),
            Self::Cyan => (t.c("bot-avatar-cyan-bg"), t.c("bot-avatar-cyan-fg")),
            Self::Plum => (t.c("bot-avatar-plum-bg"), t.c("bot-avatar-plum-fg")),
        }
    }

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Fox => t.tr("Fox", "狐橙"),
            Self::Slate => t.tr("Slate", "岩灰"),
            Self::Sage => t.tr("Sage", "鼠尾草"),
            Self::Indigo => t.tr("Indigo", "靛蓝"),
            Self::Amber => t.tr("Amber", "琥珀"),
            Self::Rose => t.tr("Rose", "蔷薇"),
            Self::Cyan => t.tr("Cyan", "青蓝"),
            Self::Plum => t.tr("Plum", "梅紫"),
        }
    }
}

pub(crate) fn bot_avatar_box(palette: BotPalette, name: &str, size_px: f32, t: Theme) -> Div {
    let (bg, fg) = palette.colors(t);
    let radius = (size_px * 0.28).round();
    let initial: SharedString = name
        .trim()
        .chars()
        .next()
        .map(|ch| ch.to_uppercase().to_string())
        .unwrap_or_else(|| "B".to_string())
        .into();

    div()
        .relative()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .w(px(size_px))
        .h(px(size_px))
        .rounded(px(radius))
        .bg(bg)
        .border_1()
        .border_color(fg.opacity(0.18))
        .overflow_hidden()
        .child(
            gpui::canvas(
                move |_, _, _| (),
                move |bounds, _, window, _| {
                    let ox = px_val(bounds.origin.x);
                    let oy = px_val(bounds.origin.y);
                    let w = px_val(bounds.size.width);
                    let h = px_val(bounds.size.height);

                    let mut left_ear = PathBuilder::fill();
                    left_ear.move_to(point(px(ox + w * 0.16), px(oy + h * 0.34)));
                    left_ear.line_to(point(px(ox + w * 0.28), px(oy + h * 0.12)));
                    left_ear.line_to(point(px(ox + w * 0.44), px(oy + h * 0.28)));
                    left_ear.close();
                    if let Ok(path) = left_ear.build() {
                        window.paint_path(path, fg.opacity(0.18));
                    }

                    let mut right_ear = PathBuilder::fill();
                    right_ear.move_to(point(px(ox + w * 0.84), px(oy + h * 0.34)));
                    right_ear.line_to(point(px(ox + w * 0.72), px(oy + h * 0.12)));
                    right_ear.line_to(point(px(ox + w * 0.56), px(oy + h * 0.28)));
                    right_ear.close();
                    if let Ok(path) = right_ear.build() {
                        window.paint_path(path, fg.opacity(0.24));
                    }
                },
            )
            .size_full()
            .absolute()
            .top_0()
            .left_0(),
        )
        .child(
            div()
                .mt(px(size_px * 0.06))
                .text_size(px((size_px * 0.4).round().max(11.0)))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(fg)
                .child(initial),
        )
}

pub(crate) fn empty_card(
    icon_name: &'static str,
    title: &'static str,
    desc: &'static str,
    t: Theme,
) -> Div {
    col()
        .items_center()
        .justify_center()
        .w_full()
        .px(px(24.0))
        .py(px(32.0))
        .gap(px(8.0))
        .rounded(px(12.0))
        .border_1()
        .border_color(t.c("border-subtle"))
        .bg(t.c("bg-surface"))
        .child(
            row()
                .justify_center()
                .w(px(36.0))
                .h(px(36.0))
                .mb(px(2.0))
                .rounded(px(9.0))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(icon(icon_name, 17.5, t.c("icon-default"))),
        )
        .child(
            div()
                .text_size(px(13.5))
                .line_height(px(19.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("text-primary"))
                .text_center()
                .child(title),
        )
        .child(
            div()
                .max_w(px(420.0))
                .text_size(px(12.5))
                .line_height(px(18.5))
                .text_color(t.c("text-secondary"))
                .text_center()
                .child(desc),
        )
}

pub(crate) fn is_live_session(s: &Session) -> bool {
    !s.archived && !s.messages.is_empty()
}

impl Workbench {
    pub(crate) fn has_live_sessions(&self) -> bool {
        self.sessions.iter().any(is_live_session)
    }

    pub(crate) fn live_session_indices(&self) -> Vec<usize> {
        self.sessions
            .iter()
            .enumerate()
            .filter_map(|(i, s)| is_live_session(s).then_some(i))
            .collect()
    }

    pub(crate) fn live_projects(&self) -> Vec<String> {
        let mut out = Vec::new();
        for s in &self.sessions {
            if !is_live_session(s) {
                continue;
            }
            let name = s.project.trim();
            if !name.is_empty() && !out.iter().any(|p| p == name) {
                out.push(name.to_string());
            }
        }
        out
    }

    pub(crate) fn deck_session_idx(&self) -> Option<usize> {
        self.sessions
            .iter()
            .position(|s| self.live_example_artifact(s) == Some(ExampleArtifact::RetentionDeck))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mix_weights_visible_channels_by_alpha() {
        let dark = black_alpha(0.25);
        let light = Hsla {
            l: 1.0,
            ..black_alpha(0.75)
        };
        let result = Rgba::from(mix(dark, light, 0.5));
        assert_eq!(result.a, 0.5);
        for channel in [result.r, result.g, result.b] {
            assert!((channel - 0.75).abs() < 1e-5);
        }
        assert_eq!(mix(dark, light, -1.0), dark);
        assert_eq!(mix(dark, light, 2.0), light);
        assert_eq!(
            mix(dark.opacity(0.0), light.opacity(0.0), 0.5),
            black_alpha(0.0)
        );
    }

    #[test]
    fn mixing_hover_with_transparent_matches_shell_frame_in_both_themes() {
        for dark in [false, true] {
            let t = Theme {
                dark,
                zh: false,
                ui: 13.0,
                prose: 14.0,
                reduce_motion: false,
                reduce_transparency: false,
            };
            let actual = Rgba::from(mix(t.c("bg-hover"), black_alpha(0.0), 0.5));
            let frame = Rgba::from(t.c("shell-frame"));
            // Both input and expected tokens are rounded to eight-bit channels.
            for (a, b) in [
                (actual.r, frame.r),
                (actual.g, frame.g),
                (actual.b, frame.b),
                (actual.a, frame.a),
            ] {
                assert!(
                    (a - b).abs() <= 1.0 / 255.0,
                    "dark={dark}: {actual:?} vs {frame:?}"
                );
            }
        }
    }
}
