//! AffectUI SetButton. The half-pixel strokes are shadows so they never
//! change the content box, including on fractional display scales.
use super::*;
use gpui::{black, rgb, white};

#[derive(Clone, Copy)]
struct Size {
    height: f32,
    pad: f32,
    gap: f32,
    font: f32,
    line: f32,
    icon: f32,
}

const REGULAR: Size = Size {
    height: 28.,
    pad: 10.,
    gap: 6.,
    font: 13.,
    line: 20.,
    icon: 16.,
};
const SMALL: Size = Size {
    height: 24.,
    pad: 8.,
    gap: 4.,
    font: 12.,
    line: 16.,
    icon: 14.,
};

impl Size {
    fn padding(self, icon: bool, icon_only: bool) -> (f32, f32) {
        if icon_only {
            let pad = (self.height - self.icon) / 2.;
            (pad, pad)
        } else {
            (self.pad - if icon { 2. } else { 0. }, self.pad)
        }
    }
}

fn base(
    t: Theme,
    id: impl Into<ElementId>,
    label: &str,
    size: Size,
    leading: bool,
    icon_only: bool,
) -> Stateful<Div> {
    shape(t, button(t, id, label), label, size, leading, icon_only)
}

fn shape(
    t: Theme,
    control: Stateful<Div>,
    label: &str,
    size: Size,
    leading: bool,
    icon_only: bool,
) -> Stateful<Div> {
    let (start, end) = size.padding(leading, icon_only);
    control
        .h(px(size.height * t.ui_scale()))
        .pl(px(start))
        .pr(px(end))
        .gap(px(size.gap))
        .justify_center()
        .min_w_0()
        .max_w_full()
        .rounded(px(super::super::themes::radius("button-radius", 6.)))
        .text_size(px(size.font * t.ui_scale()))
        .line_height(px(size.line * t.ui_scale()))
        .whitespace_nowrap()
        .font_weight(crate::ui::text_medium(label))
}

fn primary_shadow(t: Theme, hover: bool) -> Vec<BoxShadow> {
    let color = t.c("control-on").opacity(if hover { 0.4 } else { 0.28 });
    vec![css_shadow(0., 0., color).spread_radius(px(0.5)).inset()]
}
fn secondary_shadow(t: Theme, hover: bool, custom: bool) -> Vec<BoxShadow> {
    if custom {
        let mut layers = card_shadows(t, false);
        if hover {
            layers[0] = css_shadow(0., 0., t.c("border-default")).spread_radius(px(0.5))
        }
        return layers;
    }
    if t.dark {
        vec![
            css_shadow(0., 0., white().opacity(if hover { 0.16 } else { 0.10 }))
                .spread_radius(px(0.5)),
            css_shadow(1., 2., black().opacity(0.40)),
        ]
    } else {
        vec![
            css_shadow(0., 0., black().opacity(if hover { 0.10 } else { 0.06 }))
                .spread_radius(px(0.5)),
            css_shadow(1., 1., black().opacity(if hover { 0.12 } else { 0.10 }))
                .spread_radius(px(-1.)),
            css_shadow(
                1.,
                if hover { 3. } else { 2. },
                black().opacity(if hover { 0.07 } else { 0.05 }),
            ),
        ]
    }
}

fn secondary_colors(t: Theme, custom: bool) -> (Hsla, Hsla, Hsla) {
    if custom {
        (t.c("shell-card"), t.c("text-primary"), t.c("icon-default"))
    } else if t.dark {
        (
            rgb(0x1c1c1e).into(),
            white().opacity(0.90),
            white().opacity(0.50),
        )
    } else {
        (white(), black(), black().opacity(0.447))
    }
}

pub(crate) fn disabled_secondary_btn_small(
    t: Theme,
    id: impl Into<ElementId>,
    label: &str,
) -> Stateful<Div> {
    let custom = super::super::themes::custom();
    let (bg, fg, _) = secondary_colors(t, custom);
    let control = row()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(SharedString::new(label));
    // GPUI fades individual paint layers. Keep the face opaque so its shadow
    // cannot show through the middle of the disabled button.
    let mut shadows = secondary_shadow(t, false, custom);
    for layer in &mut shadows {
        layer.color = layer.color.opacity(0.4);
    }
    shape(t, control, label, SMALL, false, false)
        .bg(t.c("bg-app").blend(bg.opacity(0.4)))
        .text_color(fg.opacity(0.4))
        .shadow(shadows)
        .child(SharedString::new(label))
}

fn secondary(
    t: Theme,
    id: impl Into<ElementId>,
    label: &str,
    leading_icon: Option<&'static str>,
    size: Size,
) -> Stateful<Div> {
    let custom = super::super::themes::custom();
    let (bg, fg, ink) = secondary_colors(t, custom);
    let hover = secondary_shadow(t, true, custom);
    base(
        t,
        id,
        label,
        size,
        leading_icon.is_some(),
        label.is_empty() && leading_icon.is_some(),
    )
    .bg(bg)
    .text_color(fg)
    .shadow(secondary_shadow(t, false, custom))
    .hover(move |s| s.shadow(hover.clone()))
    .when_some(leading_icon, |el, ic| el.child(icon(ic, size.icon, ink)))
    .when(!label.is_empty(), |el| el.child(SharedString::new(label)))
}
pub(crate) fn secondary_btn(
    t: Theme,
    id: impl Into<ElementId>,
    label: &str,
    leading_icon: Option<&'static str>,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    secondary(t, id, label, leading_icon, REGULAR)
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
}

pub(crate) fn secondary_btn_small(
    t: Theme,
    id: impl Into<ElementId>,
    label: &str,
    leading_icon: Option<&'static str>,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    secondary(t, id, label, leading_icon, SMALL)
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
}

fn primary(
    t: Theme,
    id: impl Into<ElementId>,
    label: &str,
    leading_icon: Option<&'static str>,
    size: Size,
) -> Stateful<Div> {
    let hover = primary_shadow(t, true);
    base(
        t,
        id,
        label,
        size,
        leading_icon.is_some(),
        label.is_empty() && leading_icon.is_some(),
    )
    .bg(t.c("primary-from"))
    .text_color(t.c("primary-foreground"))
    .shadow(primary_shadow(t, false))
    .hover(move |s| s.bg(t.c("primary-hover-from")).shadow(hover.clone()))
    .when_some(leading_icon, |el, ic| {
        el.child(icon(ic, size.icon, t.c("primary-foreground")))
    })
    .when(!label.is_empty(), |el| el.child(SharedString::new(label)))
}

pub(crate) fn primary_btn(
    t: Theme,
    id: impl Into<ElementId>,
    label: &str,
    leading_icon: Option<&'static str>,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    primary(t, id, label, leading_icon, REGULAR)
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
}

pub(crate) fn primary_btn_small(
    t: Theme,
    id: impl Into<ElementId>,
    label: &str,
    enabled: bool,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    if enabled {
        return primary(t, id, label, None, SMALL)
            .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)));
    }
    let control = row()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(SharedString::new(label));
    shape(t, control, label, SMALL, false, false)
        .bg(t.c("primary-from").opacity(0.4))
        .text_color(t.c("primary-foreground").opacity(0.4))
        .child(SharedString::new(label))
}

pub(crate) fn ghost_btn(
    t: Theme,
    id: impl Into<ElementId>,
    label: &str,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    ghost(t, id, label, REGULAR, cx, on_click)
}

pub(crate) fn ghost_btn_small(
    t: Theme,
    id: impl Into<ElementId>,
    label: &str,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    ghost(t, id, label, SMALL, cx, on_click)
}

fn ghost(
    t: Theme,
    id: impl Into<ElementId>,
    label: &str,
    size: Size,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    let (color, active, hover) = if super::super::themes::custom() {
        (t.c("text-tertiary"), t.c("text-primary"), t.c("bg-hover"))
    } else if t.dark {
        (
            white().opacity(0.62),
            white().opacity(0.9),
            white().opacity(0.06),
        )
    } else {
        (
            black().opacity(0.61),
            black().opacity(0.88),
            black().opacity(0.03),
        )
    };
    base(t, id, label, size, false, label.is_empty())
        .text_color(color)
        .hover(move |s| s.bg(hover).text_color(active))
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        .when(!label.is_empty(), |el| el.child(SharedString::new(label)))
}

pub(crate) fn danger_btn(
    t: Theme,
    id: impl Into<ElementId>,
    label: &str,
    filled: bool,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    let custom = super::super::themes::custom();
    let shade = if custom {
        t.c("danger")
    } else {
        rgb(0xe5484d).into()
    };
    let (bg, fg, hover) = if filled {
        (t.c("danger"), t.c("on-fill"), t.c("danger").opacity(0.88))
    } else if t.dark && !custom {
        (
            shade.opacity(0.14),
            rgb(0xff6369).into(),
            shade.opacity(0.2),
        )
    } else {
        (shade.opacity(0.08), shade, shade.opacity(0.12))
    };
    base(t, id, label, REGULAR, false, false)
        .bg(bg)
        .text_color(fg)
        .hover(move |s| s.bg(hover))
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        .child(SharedString::new(label))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn upstream_settings_button_metrics_preserve_icon_slot_and_padding() {
        let (a, b) = REGULAR.padding(true, false);
        assert_eq!(a + REGULAR.icon + REGULAR.gap + 65. + b, 105.);
        assert_eq!(REGULAR.height, 28.);
        assert_eq!(SMALL.height, 24.);
        assert_eq!(SMALL.padding(true, false), (6., 8.));
        assert_eq!(REGULAR.padding(false, false), (10., 10.));
        for size in [REGULAR, SMALL] {
            let (left, right) = size.padding(true, true);
            assert_eq!(left + size.icon + right, size.height);
        }
    }
}
