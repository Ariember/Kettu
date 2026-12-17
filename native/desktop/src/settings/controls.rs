use std::sync::{Arc, LazyLock};

use gpui::{
    AnyElement, BoxShadow, Context, Div, ElementId, FontWeight, Hsla, Image, ImageFormat,
    SharedString, Stateful, Window, div, prelude::*, px,
};

use crate::{
    Workbench,
    ui::{Theme, col, icon, row},
};

#[derive(Copy, Clone, Eq, PartialEq)]
pub(crate) enum PillTone {
    Neutral,
    Accent,
    Success,
    Warning,
}

#[derive(Copy, Clone)]
pub(crate) struct RowState<'a> {
    pub flashed: Option<&'static str>,
    pub focused: Option<&'static str>,
    pub reveal_scroll: Option<&'a gpui::ScrollHandle>,
    pub narrow: bool,
}

impl RowState<'_> {
    fn apply(
        self,
        row: Stateful<Div>,
        id: &'static str,
        t: Theme,
        first: bool,
        title: &str,
    ) -> Stateful<Div> {
        row.role(gpui::Role::Group)
            .aria_label(SharedString::new(title))
            .relative()
            .when(!first, |el| {
                el.child(
                    div()
                        .absolute()
                        .inset_0()
                        .border_t(px(0.5))
                        .border_color(t.c("border-subtle")),
                )
            })
            .when(self.flashed == Some(id), |el| el.bg(t.c("tone-amber-fill")))
            .when(self.focused.or(self.flashed) == Some(id), |el| {
                let only_if_hidden = self.focused.is_some();
                el.when_some(self.reveal_scroll.cloned(), |el, scroll| {
                    el.child(
                        gpui::canvas(
                            move |bounds, window, _| {
                                let scroll = scroll.clone();
                                window.on_next_frame(move |window, _| {
                                    let viewport = scroll.bounds();
                                    if only_if_hidden
                                        && viewport.top() <= bounds.top()
                                        && bounds.bottom() <= viewport.bottom()
                                    {
                                        return;
                                    }
                                    let mut offset = scroll.offset();
                                    offset.y += viewport.center().y - bounds.center().y;
                                    scroll.set_offset(offset);
                                    window.refresh();
                                });
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                })
            })
    }
}

pub(crate) fn page_header(t: Theme, title: &str, subtitle: &str) -> Div {
    col()
        .gap(px(4.))
        .child(
            div()
                .text_size(px(24.))
                .line_height(px(32.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-strong"))
                .child(SharedString::from(title.to_owned())),
        )
        .child(
            div()
                .text_size(px(t.ui))
                .line_height(px(20.))
                .text_color(t.c("shell-text"))
                .child(SharedString::from(subtitle.to_owned())),
        )
}

pub(crate) fn subpage_header(
    t: Theme,
    id: impl Into<ElementId>,
    back_label: &str,
    title: &str,
    subtitle: &str,
    cx: &mut Context<Workbench>,
    on_back: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Div {
    col()
        .gap(px(10.))
        .child(
            row().child(
                button(t, id, back_label)
                    .gap(px(5.))
                    .px(px(8.))
                    .py(px(4.))
                    .ml(px(-8.))
                    .rounded(px(6.))
                    .text_size(px(t.ui - 0.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-muted"))
                    .hover(|s| s.bg(t.c("shell-hover")).text_color(t.c("shell-ink")))
                    .on_click(cx.listener(move |this, _, window, cx| on_back(this, window, cx)))
                    .child(icon("ArrowLeft01Icon", 14., t.c("shell-muted")))
                    .child(SharedString::from(back_label.to_owned())),
            ),
        )
        .child(page_header(t, title, subtitle))
}

pub(crate) fn first_group_head(
    t: Theme,
    label: &str,
    count: Option<usize>,
    right: Option<AnyElement>,
    desc: Option<&str>,
) -> Div {
    group_head_with_margin(t, 28., label, count, right, desc)
}

pub(crate) fn group_head(
    t: Theme,
    label: &str,
    count: Option<usize>,
    right: Option<AnyElement>,
    desc: Option<&str>,
) -> Div {
    group_head_with_margin(t, 36., label, count, right, desc)
}

fn group_head_with_margin(
    t: Theme,
    top_margin: f32,
    label: &str,
    count: Option<usize>,
    right: Option<AnyElement>,
    desc: Option<&str>,
) -> Div {
    col()
        .mt(px(top_margin))
        .gap(px(2.))
        .child(
            row()
                .justify_between()
                .gap(px(12.))
                .child(
                    row()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(t.ui + 1.))
                                .line_height(px(20.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("shell-strong"))
                                .child(SharedString::from(label.to_owned())),
                        )
                        .when_some(count, |el, n| {
                            el.child(
                                div()
                                    .text_size(px(t.ui))
                                    .text_color(t.c("shell-faint"))
                                    .child(format!("· {n}")),
                            )
                        }),
                )
                .when_some(right, |el, action| el.child(action)),
        )
        .when_some(desc, |el, text| {
            el.child(
                div()
                    .text_size(px(t.ui))
                    .line_height(px(20.))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(text.to_owned())),
            )
        })
}

fn button(t: Theme, id: impl Into<ElementId>, label: &str) -> Stateful<Div> {
    row()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(SharedString::new(label))
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| {
            s.shadow(vec![
                BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color"))
                    .spread_radius(px(1.5))
                    .inset(),
            ])
        })
        .cursor_pointer()
}

// GPUI passes the standard deviation to the shader. CSS specifies twice that value.
pub(super) fn css_shadow(y: f32, blur: f32, color: Hsla) -> BoxShadow {
    BoxShadow::new(px(0.), px(y), color).blur_radius(px(blur / 2.))
}

pub(super) fn card_shadows(t: Theme, focused: bool) -> Vec<BoxShadow> {
    let ink = t.c("canvas-ink");
    let mut shadows = vec![css_shadow(0., 0., t.c("border-subtle")).spread_radius(px(0.5))];
    if !t.dark {
        shadows.push(css_shadow(1., 1., ink.opacity(0.1)).spread_radius(px(-1.)));
    }
    shadows.push(css_shadow(
        1.,
        2.,
        ink.opacity(if t.dark { 0.4 } else { 0.05 }),
    ));
    if focused {
        shadows.push(css_shadow(0., 0., t.c("shell-accent-soft")).spread_radius(px(3.)));
    }
    shadows
}

pub(crate) fn card(t: Theme, first_without_group: bool) -> Div {
    col()
        .mt(px(if first_without_group { 24. } else { 12. }))
        .rounded(px(12.))
        .bg(t.c("shell-card"))
        .shadow(card_shadows(t, false))
        .overflow_hidden()
}

pub(crate) fn setting_row(
    t: Theme,
    row_id: &'static str,
    state: RowState<'_>,
    first: bool,
    title: &str,
    desc: Option<&str>,
    control: impl IntoElement,
) -> Stateful<Div> {
    let content = if state.narrow {
        col()
            .py(px(12.))
            .px(px(14.))
            .gap(px(10.))
            .child(row_label(t, title, desc).w_full())
            .child(row().flex_wrap().gap(px(8.)).child(control))
    } else {
        row()
            .min_h(px(60.))
            .py(px(10.))
            .pl(px(16.))
            .pr(px(12.))
            .gap(px(24.))
            .justify_between()
            .child(row_label(t, title, desc))
            .child(div().flex_shrink_0().child(control))
    };
    state.apply(content.id(row_id), row_id, t, first, title)
}

pub(crate) fn setting_block_row(
    t: Theme,
    slot: (&'static str, RowState<'_>, bool),
    text: (&str, Option<&str>),
    header_right: Option<AnyElement>,
    body: impl IntoElement,
) -> Stateful<Div> {
    let (row_id, state, first) = slot;
    let (title, desc) = text;
    let head = if state.narrow {
        col()
            .gap(px(10.))
            .child(row_label(t, title, desc).w_full())
            .when_some(header_right, |el, r| {
                el.child(row().flex_wrap().gap(px(8.)).child(r))
            })
    } else {
        row()
            .justify_between()
            .gap(px(24.))
            .child(row_label(t, title, desc))
            .when_some(header_right, |el, r| {
                el.child(div().flex_shrink_0().child(r))
            })
    };

    let base = state.apply(col().id(row_id).gap(px(10.)), row_id, t, first, title);
    if state.narrow {
        base.py(px(12.)).px(px(14.)).child(head).child(body)
    } else {
        base.py(px(10.))
            .pl(px(16.))
            .pr(px(12.))
            .child(head)
            .child(body)
    }
}

pub(crate) fn nav_row(
    t: Theme,
    slot: (impl Into<ElementId>, bool),
    leading: Option<AnyElement>,
    text: (&str, Option<&str>),
    trailing_meta: Option<&str>,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    let (id, first) = slot;
    let (title, desc) = text;
    button(t, id, title)
        .min_h(px(60.))
        .py(px(10.))
        .pl(px(16.))
        .pr(px(12.))
        .gap(px(12.))
        .justify_between()
        .when(!first, |el| {
            el.border_t_1().border_color(t.c("border-subtle"))
        })
        .hover(|s| s.bg(t.c("shell-hover")))
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        .child(
            row()
                .flex_1()
                .min_w_0()
                .gap(px(12.))
                .when_some(leading, |el, lead| {
                    el.child(div().flex_shrink_0().child(lead))
                })
                .child(row_label(t, title, desc)),
        )
        .child(
            row()
                .flex_shrink_0()
                .gap(px(6.))
                .when_some(trailing_meta, |el, meta| {
                    el.child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-muted"))
                            .child(SharedString::from(meta.to_owned())),
                    )
                })
                .child(icon("ArrowRight01Icon", 15., t.c("shell-faint"))),
        )
}

pub(crate) fn row_label(t: Theme, title: &str, desc: Option<&str>) -> Div {
    col()
        .flex_1()
        .min_w_0()
        .child(
            div()
                .text_size(px(t.ui))
                .line_height(px(20.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-strong"))
                .child(SharedString::from(title.to_owned())),
        )
        .when_some(desc, |el, d| {
            el.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .line_height(px(16.))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(d.to_owned())),
            )
        })
}

fn switch_inset(scale: f32) -> f32 {
    // Chromium snaps each side of the transparent 2px switch border down independently.
    (2. * scale).floor() / scale
}

#[derive(IntoElement)]
struct SwitchTrack {
    theme: Theme,
    on: bool,
    disabled: bool,
}

impl RenderOnce for SwitchTrack {
    fn render(self, window: &mut Window, _: &mut gpui::App) -> impl IntoElement {
        let t = self.theme;
        let inset = switch_inset(window.scale_factor());
        let thumb_size = 20. - 2. * inset;
        // Blend each visible surface against the card to match group opacity.
        let fill = |color: Hsla| {
            if self.disabled {
                t.c("shell-card").blend(color.opacity(0.45))
            } else {
                color
            }
        };
        row()
            .w(px(32.))
            .h(px(20.))
            .rounded(px(6.))
            .bg(fill(if self.on {
                t.c("shell-switch-on")
            } else {
                t.c("shell-toggle-off")
            }))
            .px(px(inset))
            .when(self.on, |s| s.justify_end())
            .child(
                div()
                    .size(px(thumb_size))
                    .rounded(px(4.5))
                    .bg(fill(t.c("switch-thumb")))
                    .shadow(vec![css_shadow(
                        1.,
                        3.,
                        t.c("canvas-ink")
                            .opacity(if self.disabled { 0.22 * 0.45 } else { 0.22 }),
                    )]),
            )
    }
}

pub(crate) fn switch_btn(
    t: Theme,
    id: impl Into<ElementId>,
    on: bool,
    disabled: bool,
    cx: &mut Context<Workbench>,
    on_toggle: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    // Keep a 44 x 32 hit target while the track occupies 32 x 20 in the row.
    row()
        .id(id)
        .role(gpui::Role::Switch)
        .aria_toggled(on.into())
        .w(px(44.))
        .h(px(32.))
        .m(px(-6.))
        .justify_center()
        .rounded(px(8.))
        .when(!disabled, |s| {
            s.cursor_pointer()
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.border(px(2.)).border_color(t.c("focus-ring-color")))
                .on_click(cx.listener(move |this, _, window, cx| on_toggle(this, window, cx)))
        })
        .child(SwitchTrack {
            theme: t,
            on,
            disabled,
        })
}

pub(crate) fn segmented<V: Copy + Eq + 'static>(
    t: Theme,
    id_prefix: &'static str,
    current: V,
    options: &[(V, &str)],
    cx: &mut Context<Workbench>,
    on_select: impl Fn(&mut Workbench, V, &mut Window, &mut Context<Workbench>) + Copy + 'static,
) -> Div {
    let mut track = row()
        .h(px(30.))
        .p(px(2.))
        .gap(px(2.))
        .rounded(px(8.))
        .bg(t.c("segment-track"));

    for (idx, (val, label)) in options.iter().copied().enumerate() {
        let active = val == current;
        let seg = button(t, (id_prefix, idx), label)
            .aria_selected(active)
            .h(px(26.))
            .px(px(10.))
            .rounded(px(6.))
            .justify_center()
            .text_size(px(t.ui - 0.5))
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
            .when(active, |s| {
                s.bg(t.c("segment-thumb"))
                    .border_1()
                    .border_color(t.c("segment-thumb-border"))
            })
            .when(!active, |s| s.hover(|h| h.text_color(t.c("shell-ink"))))
            .on_click(cx.listener(move |this, _, window, cx| {
                if !active {
                    on_select(this, val, window, cx);
                }
            }))
            .child(SharedString::from(label.to_owned()));
        track = track.child(seg);
    }

    track
}

fn flag(t: Theme, source: &Arc<Image>) -> Div {
    div()
        .relative()
        .w(px(16.))
        .h(px(16. * 2. / 3.))
        .child(gpui::img(source.clone()).size_full().rounded(px(2.)))
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(px(2.))
                .border(px(0.5))
                .border_color(t.c("border-subtle")),
        )
}

pub(crate) fn us_flag(t: Theme) -> Div {
    static FLAG: LazyLock<Arc<Image>> = LazyLock::new(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Svg,
            include_bytes!("../../../../node_modules/country-flag-icons/3x2/US.svg").to_vec(),
        ))
    });
    flag(t, &FLAG)
}

pub(crate) fn cn_flag(t: Theme) -> Div {
    static FLAG: LazyLock<Arc<Image>> = LazyLock::new(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Svg,
            include_bytes!("../../../../node_modules/country-flag-icons/3x2/CN.svg").to_vec(),
        ))
    });
    flag(t, &FLAG)
}

pub(crate) fn select_trigger(
    t: Theme,
    menu_id: &'static str,
    open_menu: Option<&'static str>,
    leading_icon: Option<&'static str>,
    current_label: &str,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let lead = leading_icon.map(|ic| icon(ic, 14., t.c("shell-muted")).into_any_element());
    select_trigger_lead(t, menu_id, open_menu, lead, current_label, cx)
}

pub(super) fn select_button(t: Theme, id: &'static str, label: &str, open: bool) -> Stateful<Div> {
    let shadow = if open {
        css_shadow(0., 0., t.c("shell-accent-soft")).spread_radius(px(3.))
    } else {
        css_shadow(1., 1., t.c("canvas-ink").opacity(0.03))
    };
    button(t, id, label)
        .aria_expanded(open)
        .h(px(32.))
        .px(px(10.))
        .gap(px(8.))
        .justify_between()
        .rounded(px(8.))
        .bg(t.c("shell-card"))
        .border(px(0.5))
        .border_color(t.c("border-subtle"))
        .shadow(vec![shadow])
        .hover(|s| s.border_color(t.c("border-strong")).bg(t.c("shell-hover")))
}

pub(crate) fn select_trigger_lead(
    t: Theme,
    menu_id: &'static str,
    open_menu: Option<&'static str>,
    leading: Option<AnyElement>,
    current_label: &str,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let is_open = open_menu == Some(menu_id);
    select_button(t, menu_id, current_label, is_open)
        .w(px(210.))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.settings.host_picker_open = false;
            if this.settings.open_menu == Some(menu_id) {
                this.settings.open_menu = None;
            } else {
                this.settings.open_menu = Some(menu_id);
            }
            cx.notify();
        }))
        .child(
            row()
                .flex_1()
                .min_w_0()
                .gap(px(8.))
                .when_some(leading, |el, lead| {
                    el.child(
                        row()
                            .w(px(16.))
                            .h(px(16.))
                            .flex_shrink_0()
                            .justify_center()
                            .child(lead),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(t.ui))
                        .font_weight(FontWeight::NORMAL)
                        .text_color(t.c("shell-ink"))
                        .child(SharedString::from(current_label.to_owned())),
                ),
        )
        .child(icon("ArrowDown01Icon", 14., t.c("shell-faint")))
}

pub(crate) fn inline_select_menu<V: Copy + Eq + 'static>(
    t: Theme,
    menu_id: &'static str,
    current: V,
    options: &[(V, &str, Option<&str>)],
    cx: &mut Context<Workbench>,
    on_pick: impl Fn(&mut Workbench, V, &mut Window, &mut Context<Workbench>) + Copy + 'static,
) -> Div {
    inline_select_menu_lead(
        t,
        menu_id,
        current,
        options,
        None::<fn(Theme, V) -> AnyElement>,
        cx,
        on_pick,
    )
}

pub(crate) fn inline_select_menu_lead<V: Copy + Eq + 'static, F: Fn(Theme, V) -> AnyElement>(
    t: Theme,
    menu_id: &'static str,
    current: V,
    options: &[(V, &str, Option<&str>)],
    lead_fn: Option<F>,
    cx: &mut Context<Workbench>,
    on_pick: impl Fn(&mut Workbench, V, &mut Window, &mut Context<Workbench>) + Copy + 'static,
) -> Div {
    let mut list = col()
        .mx(px(12.))
        .mb(px(10.))
        .p(px(4.))
        .gap(px(2.))
        .rounded(px(9.))
        .bg(t.c("bg-app"))
        .border_1()
        .border_color(t.c("border-default"));

    for (idx, (val, label, hint)) in options.iter().copied().enumerate() {
        let active = val == current;
        let leading = lead_fn.as_ref().map(|f| f(t, val));
        let item = button(t, (menu_id, idx), label)
            .aria_selected(active)
            .min_h(px(32.))
            .px(px(10.))
            .py(px(5.))
            .gap(px(10.))
            .rounded(px(6.))
            .justify_between()
            .when(active, |s| s.bg(t.c("shell-select")))
            .hover(|s| s.bg(t.c("bg-hover")))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.settings.open_menu = None;
                on_pick(this, val, window, cx);
                cx.notify();
            }))
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .gap(px(8.))
                    .when_some(leading, |el, lead| {
                        el.child(
                            row()
                                .w(px(16.))
                                .h(px(16.))
                                .flex_shrink_0()
                                .justify_center()
                                .child(lead),
                        )
                    })
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(t.ui - 0.5))
                                    .font_weight(if active {
                                        FontWeight::MEDIUM
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(t.c("shell-ink"))
                                    .child(SharedString::from(label.to_owned())),
                            )
                            .when_some(hint, |el, h| {
                                el.child(
                                    div()
                                        .text_size(px(t.ui - 1.5))
                                        .text_color(t.c("shell-muted"))
                                        .child(SharedString::from(h.to_owned())),
                                )
                            }),
                    ),
            )
            .child(if active {
                icon("Tick02Icon", 14., t.c("control-on")).into_any_element()
            } else {
                div().w(px(14.)).h(px(14.)).into_any_element()
            });
        list = list.child(item);
    }

    list
}

pub(crate) fn secondary_btn(
    t: Theme,
    id: impl Into<ElementId>,
    label: &str,
    leading_icon: Option<&'static str>,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    button(t, id, label)
        .h(px(30.))
        .px(px(11.))
        .gap(px(6.))
        .rounded(px(7.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-default"))
        .text_size(px(t.ui - 0.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("shell-ink"))
        .hover(|s| s.bg(t.c("shell-hover")).border_color(t.c("border-strong")))
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        .when_some(leading_icon, |el, ic| {
            el.child(icon(ic, 14., t.c("shell-muted")))
        })
        .child(SharedString::from(label.to_owned()))
}

pub(crate) fn primary_btn(
    t: Theme,
    id: impl Into<ElementId>,
    label: &str,
    leading_icon: Option<&'static str>,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    button(t, id, label)
        .h(px(30.))
        .px(px(12.))
        .gap(px(6.))
        .rounded(px(7.))
        .bg(t.c("primary-from"))
        .text_size(px(t.ui - 0.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("primary-foreground"))
        .hover(|s| s.bg(t.c("primary-hover-from")))
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        .when_some(leading_icon, |el, ic| {
            el.child(icon(ic, 14., t.c("primary-foreground")))
        })
        .child(SharedString::from(label.to_owned()))
}

pub(crate) fn ghost_btn(
    t: Theme,
    id: impl Into<ElementId>,
    label: &str,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    button(t, id, label)
        .h(px(26.))
        .px(px(8.))
        .rounded(px(6.))
        .text_size(px(t.ui - 1.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("shell-muted"))
        .hover(|s| s.bg(t.c("shell-hover")).text_color(t.c("shell-ink")))
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        .child(SharedString::from(label.to_owned()))
}

pub(crate) fn danger_btn(
    t: Theme,
    id: impl Into<ElementId>,
    label: &str,
    filled: bool,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    let bg = if filled {
        t.c("danger")
    } else {
        t.c("danger-tint")
    };
    let fg = if filled {
        t.c("on-fill")
    } else {
        t.c("danger")
    };
    button(t, id, label)
        .h(px(30.))
        .px(px(11.))
        .gap(px(6.))
        .rounded(px(7.))
        .bg(bg)
        .border_1()
        .border_color(if filled {
            t.c("danger")
        } else {
            t.c("danger-border")
        })
        .text_size(px(t.ui - 0.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .hover(|s| s.opacity(0.88))
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        .child(SharedString::from(label.to_owned()))
}

pub(crate) fn status_pill(t: Theme, tone: PillTone, label: &str) -> Div {
    let (bg, fg) = match tone {
        PillTone::Neutral => (t.c("info-tint"), t.c("shell-muted")),
        PillTone::Accent => (t.c("shell-accent-soft"), t.c("control-on")),
        PillTone::Success => (t.c("success-tint"), t.c("success")),
        PillTone::Warning => (t.c("settings-warn-bg"), t.c("settings-warn-ink")),
    };
    row()
        .h(px(22.))
        .px(px(8.))
        .rounded(px(999.))
        .bg(bg)
        .text_size(px(t.ui - 1.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .child(SharedString::from(label.to_owned()))
}

pub(crate) fn kbd_cap(t: Theme, label: &str) -> Div {
    row()
        .min_w(px(22.))
        .h(px(22.))
        .px(px(6.))
        .justify_center()
        .rounded(px(5.))
        .bg(t.c("bg-app"))
        .border_1()
        .border_color(t.c("border-default"))
        .font_family("Inter")
        .text_size(px(t.ui - 1.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("shell-ink"))
        .child(SharedString::from(label.to_owned()))
}

pub(crate) fn kbd_combo(t: Theme, caps: &[String]) -> Div {
    let mut r = row().gap(px(3.));
    for cap in caps {
        r = r.child(kbd_cap(t, cap));
    }
    r
}

pub(crate) fn isolation_banner(t: Theme, title: &str, detail: &str) -> Div {
    row()
        .mt(px(14.))
        .p(px(12.))
        .gap(px(10.))
        .items_start()
        .rounded(px(10.))
        .bg(t.c("bg-subtle"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(
            div()
                .mt(px(1.))
                .child(icon("InformationCircleIcon", 15., t.c("shell-muted"))),
        )
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(t.ui - 0.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-ink"))
                        .child(SharedString::from(title.to_owned())),
                )
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .line_height(px(17.))
                        .text_color(t.c("shell-muted"))
                        .child(SharedString::from(detail.to_owned())),
                ),
        )
}

pub(crate) fn empty_state_card(
    t: Theme,
    glyph: &'static str,
    title: &str,
    detail: &str,
    action: Option<AnyElement>,
) -> Div {
    col()
        .mt(px(10.))
        .py(px(24.))
        .px(px(20.))
        .items_center()
        .gap(px(8.))
        .rounded(px(12.))
        .bg(t.c("shell-card"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(
            row()
                .w(px(34.))
                .h(px(34.))
                .justify_center()
                .rounded(px(9.))
                .bg(t.c("bg-subtle"))
                .child(icon(glyph, 17., t.c("shell-muted"))),
        )
        .child(
            div()
                .text_size(px(t.ui))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-ink"))
                .child(SharedString::from(title.to_owned())),
        )
        .child(
            div()
                .max_w(px(420.))
                .text_center()
                .text_size(px(t.ui - 1.))
                .line_height(px(17.))
                .text_color(t.c("shell-muted"))
                .child(SharedString::from(detail.to_owned())),
        )
        .when_some(action, |el, act| el.child(div().mt(px(4.)).child(act)))
}

#[cfg(test)]
mod tests {
    use super::switch_inset;

    #[test]
    fn switch_thumb_preserves_equal_device_pixel_insets_at_fractional_scale() {
        for (scale, edge, thumb) in [
            (1., 2., 16.),
            (1.25, 2., 21.),
            (1.5, 3., 24.),
            (1.75, 3., 29.),
            (2., 4., 32.),
        ] {
            let inset = switch_inset(scale);
            assert_eq!((inset * scale).round(), edge);
            assert_eq!(((20. - 2. * inset) * scale).round(), thumb);
            assert_eq!(32. * scale - edge - thumb - 12. * scale, edge);
        }
    }
}
