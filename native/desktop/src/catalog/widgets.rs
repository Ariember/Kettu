use gpui::prelude::*;
use gpui::{
    BoxShadow, Div, ElementId, Entity, FontWeight, Hsla, MouseButton, Stateful, div, point, px, svg,
};
use gpui_component::input::{Input, InputState, Textarea, TextareaState};

use crate::catalog::data::TileBrand;
use crate::ui::{Theme, col, icon, row};

// Brand SVG vectors from the original marketplace
// (Simple Icons, https://simpleicons.org, CC0-1.0, and Chromium multi-path mark).
const SVG_GITHUB: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="black" d="M12 .297c-6.63 0-12 5.373-12 12 0 5.303 3.438 9.8 8.205 11.385.6.113.82-.258.82-.577 0-.285-.01-1.04-.015-2.04-3.338.724-4.042-1.61-4.042-1.61C4.422 18.07 3.633 17.7 3.633 17.7c-1.087-.744.084-.729.084-.729 1.205.084 1.838 1.236 1.838 1.236 1.07 1.835 2.809 1.305 3.495.998.108-.776.417-1.305.76-1.605-2.665-.3-5.466-1.332-5.466-5.93 0-1.31.465-2.38 1.235-3.22-.135-.303-.54-1.523.105-3.176 0 0 1.005-.322 3.3 1.23.96-.267 1.98-.399 3-.405 1.02.006 2.04.138 3 .405 2.28-1.552 3.285-1.23 3.285-1.23.645 1.653.24 2.873.12 3.176.765.84 1.23 1.91 1.23 3.22 0 4.61-2.805 5.625-5.475 5.92.42.36.81 1.096.81 2.22 0 1.606-.015 2.896-.015 3.286 0 .315.21.69.825.57C20.565 22.092 24 17.592 24 12.297c0-6.627-5.373-12-12-12"/></svg>"#;

const SVG_LINEAR: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="black" d="M2.886 4.18A11.982 11.982 0 0 1 11.99 0C18.624 0 24 5.376 24 12.009c0 3.64-1.62 6.903-4.18 9.105L2.887 4.18ZM1.817 5.626l16.556 16.556c-.524.33-1.075.62-1.65.866L.951 7.277c.247-.575.537-1.126.866-1.65ZM.322 9.163l14.515 14.515c-.71.172-1.443.282-2.195.322L0 11.358a12 12 0 0 1 .322-2.195Zm-.17 4.862 9.823 9.824a12.02 12.02 0 0 1-9.824-9.824Z"/></svg>"#;

const SVG_NOTION: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="black" d="M4.459 4.208c.746.606 1.026.56 2.428.466l13.215-.793c.28 0 .047-.28-.046-.326L17.86 1.968c-.42-.326-.981-.7-2.055-.607L3.01 2.295c-.466.046-.56.28-.374.466zm.793 3.08v13.904c0 .747.373 1.027 1.214.98l14.523-.84c.841-.046.935-.56.935-1.167V6.354c0-.606-.233-.933-.748-.887l-15.177.887c-.56.047-.747.327-.747.933zm14.337.745c.093.42 0 .84-.42.888l-.7.14v10.264c-.608.327-1.168.514-1.635.514-.748 0-.935-.234-1.495-.933l-4.577-7.186v6.952L12.21 19s0 .84-1.168.84l-3.222.186c-.093-.186 0-.653.327-.746l.84-.233V9.854L7.822 9.76c-.094-.42.14-1.026.793-1.073l3.456-.233 4.764 7.279v-6.44l-1.215-.139c-.093-.514.28-.887.747-.933zM1.936 1.035l13.31-.98c1.634-.14 2.055-.047 3.082.7l4.249 2.986c.7.513.934.653.934 1.213v16.378c0 1.026-.373 1.634-1.68 1.726l-15.458.934c-.98.047-1.448-.093-1.962-.747l-3.129-4.06c-.56-.747-.793-1.306-.793-1.96V2.667c0-.839.374-1.54 1.447-1.632z"/></svg>"#;

const SVG_PLAYWRIGHT: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="black" d="M23.996 7.462c-.056.837-.257 2.135-.716 3.85-.995 3.715-4.27 10.874-10.42 9.227-6.15-1.65-5.407-9.487-4.412-13.201.46-1.716.934-2.94 1.305-3.694.42-.853.846-.289 1.815.523.684.573 2.41 1.791 5.011 2.488 2.601.697 4.706.506 5.583.352 1.245-.219 1.897-.494 1.834.455Zm-9.807 3.863s-.127-1.819-1.773-2.286c-1.644-.467-2.613 1.04-2.613 1.04Zm4.058 4.539-7.769-2.172s.446 2.306 3.338 3.153c2.862.836 4.43-.98 4.43-.981Zm2.701-2.51s-.13-1.818-1.773-2.286c-1.644-.469-2.612 1.038-2.612 1.038ZM8.57 18.23c-4.749 1.279-7.261-4.224-8.021-7.08C.197 9.831.044 8.832.003 8.188c-.047-.73.455-.52 1.415-.354.677.118 2.3.261 4.308-.28a11.28 11.28 0 0 0 2.41-.956c-.058.197-.114.4-.17.61-.433 1.618-.827 4.055-.632 6.426-1.976.732-2.267 2.423-2.267 2.423l2.524-.715c.227 1.002.6 1.987 1.15 2.838a5.914 5.914 0 0 1-.171.049Zm-4.188-6.298c1.265-.333 1.363-1.631 1.363-1.631l-3.374.888s.745 1.076 2.01.743Z"/></svg>"#;

const SVG_SENTRY: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="black" d="M13.91 2.505c-.873-1.448-2.972-1.448-3.844 0L6.904 7.92a15.478 15.478 0 0 1 8.53 12.811h-2.221A13.301 13.301 0 0 0 5.784 9.814l-2.926 5.06a7.65 7.65 0 0 1 4.435 5.848H2.194a.365.365 0 0 1-.298-.534l1.413-2.402a5.16 5.16 0 0 0-1.614-.913L.296 19.275a2.182 2.182 0 0 0 .812 2.999 2.24 2.24 0 0 0 1.086.288h6.983a9.322 9.322 0 0 0-3.845-8.318l1.11-1.922a11.47 11.47 0 0 1 4.95 10.24h5.915a17.242 17.242 0 0 0-7.885-15.28l2.244-3.845a.37.37 0 0 1 .504-.13c.255.14 9.75 16.708 9.928 16.9a.365.365 0 0 1-.327.543h-2.287c.029.612.029 1.223 0 1.831h2.297a2.206 2.206 0 0 0 1.922-3.31z"/></svg>"#;

const SVG_STRIPE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="black" d="M13.976 9.15c-2.172-.806-3.356-1.426-3.356-2.409 0-.831.683-1.305 1.901-1.305 2.227 0 4.515.858 6.09 1.631l.89-5.494C18.252.975 15.697 0 12.165 0 9.667 0 7.589.654 6.104 1.872 4.56 3.147 3.757 4.992 3.757 7.218c0 4.039 2.467 5.76 6.476 7.219 2.585.92 3.445 1.574 3.445 2.583 0 .98-.84 1.545-2.354 1.545-1.875 0-4.965-.921-6.99-2.109l-.9 5.555C5.175 22.99 8.385 24 11.714 24c2.641 0 4.843-.624 6.328-1.813 1.664-1.305 2.525-3.236 2.525-5.732 0-4.128-2.524-5.851-6.594-7.305h.003z"/></svg>"#;

const SVG_VERCEL: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="black" d="m12 1.608 12 20.784H0Z"/></svg>"#;

const SVG_CHROME_GREEN: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48"><path fill="black" d="M23.31 47.99A24 24 0 0 1 3.57 11.41L14.13 29.70L24 24L33.87 29.70Z"/></svg>"#;
const SVG_CHROME_YELLOW: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48"><path fill="black" d="M45.12 12.60A24 24 0 0 1 23.31 47.99L33.87 29.70L24 24L24 12.60Z"/></svg>"#;
const SVG_CHROME_RED: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48"><path fill="black" d="M3.57 11.41A24 24 0 0 1 45.12 12.60L24 12.60L24 24L14.13 29.70Z"/></svg>"#;
const SVG_CHROME_RING: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48"><path fill="black" d="M24 12.6A11.4 11.4 0 1 0 24 35.4A11.4 11.4 0 1 0 24 12.6Z"/></svg>"#;
const SVG_CHROME_BLUE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48"><path fill="black" d="M24 15A9 9 0 1 0 24 33A9 9 0 1 0 24 15Z"/></svg>"#;

const SVG_TELEGRAM: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="black" d="M20.665 3.717l-17.73 6.837c-1.21.486-1.203 1.161-.222 1.462l4.552 1.42 10.532-6.645c.498-.303.953-.14.579.192l-8.533 7.701h-.002l.002.001-.314 4.692c.46 0 .663-.211.921-.46l2.211-2.15 4.599 3.397c.848.467 1.457.227 1.668-.785l3.019-14.228c.309-1.239-.473-1.8-1.282-1.434z"/></svg>"#;

const SVG_FEISHU_CYAN: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="black" d="M3.2 4.8c0-.6.6-1 1.1-.7l10.6 5.2c.7.3.8 1.3.2 1.8l-5.4 4.8c-.5.4-1.3.3-1.6-.3L3.4 6.2c-.1-.4-.2-.9-.2-1.4z"/></svg>"#;
const SVG_FEISHU_BLUE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="black" d="M20.8 6.4c.5-.4 1.2.1 1 .7l-3.8 11.4c-.3.9-1.3 1.3-2.1.8l-7.2-4.6c-.5-.3-.5-1.1 0-1.5l12.1-6.8z"/></svg>"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PillTone {
    Neutral,
    Info,
    Ok,
    Warn,
    Bad,
    Accent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BtnVariant {
    Primary,
    Secondary,
    Ghost,
    SolidInk,
    Danger,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BtnSize {
    Xs,
    Sm,
    Md,
}

// On Windows, CSS weight 450..549 maps
// Chinese glyphs to Microsoft YaHei Regular rather than DirectWrite's heavier medium/bold stroke.
pub(crate) fn text_medium(text: &str) -> FontWeight {
    if cfg!(target_os = "windows") && !text.is_ascii() {
        FontWeight::NORMAL
    } else {
        FontWeight::MEDIUM
    }
}

pub(crate) fn ui_medium(t: Theme) -> FontWeight {
    if cfg!(target_os = "windows") && t.zh {
        FontWeight::NORMAL
    } else {
        FontWeight::MEDIUM
    }
}

// --shell-card-shadow and --shell-card-shadow-hover. GPUI's blur radius
// is the Gaussian sigma, half the CSS blur distance.
pub(super) fn catalog_card_shadow(t: Theme, hover: bool) -> Vec<BoxShadow> {
    let ink = gpui::black();
    let edge = if t.dark {
        gpui::white().opacity(if hover { 0.16 } else { 0.10 })
    } else {
        ink.opacity(if hover { 0.10 } else { 0.06 })
    };
    if !hover {
        return crate::ui::elevated_card_shadow(t, edge);
    }
    let mut layers = vec![BoxShadow::new(px(0.), px(0.), edge).spread_radius(px(0.5))];
    if t.dark {
        layers.push(BoxShadow::new(px(0.), px(2.), ink.opacity(0.40)).blur_radius(px(3.)));
    } else {
        layers.push(
            BoxShadow::new(px(0.), px(2.), ink.opacity(0.08))
                .spread_radius(px(-1.))
                .blur_radius(px(3.)),
        );
        layers.push(BoxShadow::new(px(0.), px(1.), ink.opacity(0.05)).blur_radius(px(1.)));
    }
    layers
}

pub(crate) fn card_shadow(t: Theme) -> Vec<BoxShadow> {
    let alpha = if t.dark { 0.24 } else { 0.045 };
    vec![BoxShadow {
        color: t.c("shell-strong").opacity(alpha),
        offset: point(px(0.), px(1.)),
        blur_radius: px(2.),
        spread_radius: px(0.),
        inset: false,
    }]
}

pub(crate) fn float_shadow(t: Theme) -> Vec<BoxShadow> {
    let alpha = if t.dark { 0.42 } else { 0.12 };
    vec![BoxShadow {
        color: t.c("shell-strong").opacity(alpha),
        offset: point(px(0.), px(6.)),
        blur_radius: px(18.),
        spread_radius: px(-4.),
        inset: false,
    }]
}

pub(crate) fn thumb_shadow(t: Theme) -> Vec<BoxShadow> {
    let alpha = if t.dark { 0.32 } else { 0.08 };
    vec![BoxShadow {
        color: t.c("shell-strong").opacity(alpha),
        offset: point(px(0.), px(1.)),
        blur_radius: px(2.),
        spread_radius: px(0.),
        inset: false,
    }]
}

pub(crate) fn card_surface(t: Theme) -> Div {
    col()
        .bg(t.c("shell-card"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .rounded(px(12.))
        .shadow(card_shadow(t))
}

pub(crate) fn verified_badge(t: Theme) -> Div {
    row()
        .flex_none()
        .justify_center()
        .child(icon("CheckmarkBadge01Icon", 14., t.c("focus")))
}

pub(crate) fn status_pill(t: Theme, label: impl Into<gpui::SharedString>, tone: PillTone) -> Div {
    let text: gpui::SharedString = label.into();
    let weight = text_medium(&text);
    let (bg, fg, border): (Hsla, Hsla, Option<Hsla>) = match tone {
        PillTone::Neutral => (t.c("shell-chip"), t.c("shell-muted"), None),
        PillTone::Info => (t.c("info-tint"), t.c("info"), None),
        PillTone::Ok => (t.c("success-tint"), t.c("success"), None),
        PillTone::Warn => (
            t.c("tone-amber-fill"),
            t.c("tone-amber"),
            Some(t.c("tone-amber-edge")),
        ),
        PillTone::Bad => (
            t.c("tone-red-fill"),
            t.c("tone-red"),
            Some(t.c("tone-red-edge")),
        ),
        PillTone::Accent => (t.c("control-on-tint"), t.c("control-on"), None),
    };
    row()
        .flex_none()
        .h(px(21.))
        .px(px(8.))
        .gap(px(5.))
        .rounded(px(999.))
        .bg(bg)
        .when_some(border, |el, bc| el.border_1().border_color(bc))
        .text_size(px(11.5))
        .font_weight(weight)
        .text_color(fg)
        .whitespace_nowrap()
        .child(text)
}

pub(crate) fn isolation_pill(t: Theme) -> Div {
    row()
        .flex_none()
        .h(px(22.))
        .px(px(8.))
        .gap(px(5.))
        .rounded(px(999.))
        .bg(t.c("bg-subtle"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .text_size(px(11.5))
        .text_color(t.c("text-tertiary"))
        .whitespace_nowrap()
        .child(icon("Shield01Icon", 12., t.c("text-tertiary")))
        .child(t.tr("Local synthetic mode", "本地隔离预览模式"))
}

pub(crate) fn button_base(
    id: impl Into<ElementId>,
    label: impl Into<gpui::SharedString>,
    icon_left: Option<&'static str>,
    variant: BtnVariant,
    size: BtnSize,
    t: Theme,
) -> Stateful<Div> {
    let (h, px_pad, font_sz, icon_sz, radius) = match size {
        BtnSize::Xs => (24., 8., 11.5, 12., 6.),
        BtnSize::Sm => (28., 11., 12.5, 13.5, 7.),
        BtnSize::Md => (32., 13., 13., 14.5, 8.),
    };

    let (bg, hover_bg, fg, border) = match variant {
        BtnVariant::Primary => (
            t.c("primary-from"),
            t.c("primary-hover-from"),
            t.c("primary-foreground"),
            None,
        ),
        BtnVariant::Secondary => (
            t.c("shell-card"),
            t.c("bg-hover"),
            t.c("shell-ink"),
            Some(t.c("border-default")),
        ),
        BtnVariant::Ghost => (
            t.c("bg-app").opacity(0.),
            t.c("bg-hover"),
            t.c("shell-muted"),
            None,
        ),
        BtnVariant::SolidInk => (
            t.c("shell-ink"),
            t.c("shell-ink-hover"),
            t.c("bg-app"),
            None,
        ),
        BtnVariant::Danger => (
            t.c("tone-red-fill"),
            t.c("danger-tint"),
            t.c("tone-red"),
            Some(t.c("tone-red-edge")),
        ),
    };

    let text: gpui::SharedString = label.into();
    let has_text = !text.is_empty();
    let weight = text_medium(&text);

    row()
        .id(id.into())
        .role(gpui::Role::Button)
        .when(has_text, |el| el.aria_label(text.clone()))
        .flex_none()
        .justify_center()
        .h(px(h))
        .px(px(if has_text { px_pad } else { 7. }))
        .gap(px(5.))
        .rounded(px(radius))
        .bg(bg)
        .when_some(border, |el, bc| el.border_1().border_color(bc))
        .text_size(px(font_sz))
        .font_weight(weight)
        .text_color(fg)
        .whitespace_nowrap()
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
        .hover(move |s| s.bg(hover_bg))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .when_some(icon_left, |el, ic| el.child(icon(ic, icon_sz, fg)))
        .when(has_text, |el| el.child(text))
}

pub(crate) fn toggle_switch(id: impl Into<ElementId>, on: bool, t: Theme) -> Stateful<Div> {
    let track_bg = if on {
        t.c("switch-on")
    } else {
        t.c("shell-toggle-off")
    };
    row()
        .id(id.into())
        .role(gpui::Role::Switch)
        .flex_none()
        .w(px(34.))
        .h(px(20.))
        .px(px(2.))
        .rounded(px(999.))
        .bg(track_bg)
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .map(|el| {
            if on {
                el.justify_end()
            } else {
                el.justify_start()
            }
        })
        .child(
            div()
                .w(px(16.))
                .h(px(16.))
                .rounded(px(999.))
                .bg(t.c("switch-thumb"))
                .shadow(thumb_shadow(t)),
        )
}

pub(crate) fn kettu_input(
    state: &Entity<InputState>,
    prefix_icon: Option<&'static str>,
    cleanable: bool,
    height: f32,
    t: Theme,
) -> Div {
    let input = Input::new(state)
        .appearance(false)
        .bordered(false)
        .focus_bordered(false)
        .cleanable(cleanable)
        .text_size(px(t.ui))
        .text_color(t.c("shell-ink"))
        .map(|inp| {
            if let Some(ic) = prefix_icon {
                inp.prefix(icon(ic, 14., t.c("shell-faint")))
            } else {
                inp
            }
        });

    row()
        .h(px(height))
        .px(px(4.))
        .rounded(px(8.))
        .bg(t.c("shell-card"))
        .border_1()
        .border_color(t.c("border-default"))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(input)
}

pub(crate) fn kettu_textarea(
    state: &Entity<TextareaState>,
    height: f32,
    mono: bool,
    t: Theme,
) -> Div {
    let area = Textarea::new(state)
        .appearance(false)
        .bordered(false)
        .h(px(height - 8.))
        .text_size(px(if mono { 12.5 } else { t.ui }))
        .text_color(t.c("shell-ink"))
        .when(mono, |el| el.font_family("JetBrains Mono"));

    col()
        .w_full()
        .min_h(px(height))
        .p(px(4.))
        .rounded(px(9.))
        .bg(if mono {
            t.c("bg-code-block")
        } else {
            t.c("bg-subtle")
        })
        .border_1()
        .border_color(t.c("border-default"))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(area)
}

fn brand_svg(data: &'static [u8], size_px: f32, color: Hsla) -> gpui::Svg {
    svg()
        .data(data)
        .size(px(size_px))
        .flex_shrink_0()
        .text_color(color)
}

// Reuse the renderer's brand marks and native-plugin-icon.tsx. GPUI tints
// each SVG as a single mask, so split the colored layers at their source.
const SVG_GITLAB: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="m23.6004 9.5927-.0337-.0862L20.3.9814a.851.851 0 0 0-.3362-.405.8748.8748 0 0 0-.9997.0539.8748.8748 0 0 0-.29.4399l-2.2055 6.748H7.5375l-2.2057-6.748a.8573.8573 0 0 0-.29-.4412.8748.8748 0 0 0-.9997-.0537.8585.8585 0 0 0-.3362.4049L.4332 9.5015l-.0325.0862a6.0657 6.0657 0 0 0 2.0119 7.0105l.0113.0087.03.0213 4.976 3.7264 2.462 1.8633 1.4995 1.1321a1.0085 1.0085 0 0 0 1.2197 0l1.4995-1.1321 2.4619-1.8633 5.006-3.7489.0125-.01a6.0682 6.0682 0 0 0 2.0094-7.003z"/></svg>"#;
// Center the 38×57 view box inside the square GPUI icon mask.
const FIGMA_LAYERS: &[(&[u8], &str)] = &[
    (br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-9.5 0 57 57"><path d="M19 28.5a9.5 9.5 0 1 1 19 0 9.5 9.5 0 0 1-19 0Z"/></svg>"#, "brand-figma-blue"),
    (br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-9.5 0 57 57"><path d="M0 47.5A9.5 9.5 0 0 1 9.5 38H19v9.5a9.5 9.5 0 1 1-19 0Z"/></svg>"#, "brand-figma-green"),
    (br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-9.5 0 57 57"><path d="M19 0v19h9.5a9.5 9.5 0 1 0 0-19H19Z"/></svg>"#, "brand-figma-coral"),
    (br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-9.5 0 57 57"><path d="M0 9.5A9.5 9.5 0 0 0 9.5 19H19V0H9.5A9.5 9.5 0 0 0 0 9.5Z"/></svg>"#, "brand-figma-red"),
    (br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-9.5 0 57 57"><path d="M0 28.5A9.5 9.5 0 0 0 9.5 38H19V19H9.5A9.5 9.5 0 0 0 0 28.5Z"/></svg>"#, "brand-figma-violet"),
];
const REMOTE_DESKTOP_LAYERS: &[(&[u8], &str)] = &[
    (br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 28 28"><rect x="3" y="5" width="22" height="14.5" rx="3" fill="black" fill-opacity=".12" stroke="black" stroke-opacity=".34" stroke-width="1.2"/><path d="M10.5 23H17.5M14 19.5V23" stroke="black" stroke-opacity=".45" stroke-width="1.3" stroke-linecap="round"/></svg>"#, "bg-surface"),
    (br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 28 28"><path d="M11.5 9.5L17.5 12.2L14.5 13.4L13.3 16.4L11.5 9.5Z"/></svg>"#, "shell-accent"),
];

fn brand_layers(layers: &'static [(&[u8], &str)], size: f32, t: Theme) -> Div {
    div().relative().size(px(size)).children(
        layers
            .iter()
            .map(|&(svg, color)| brand_svg(svg, size, t.c(color)).absolute().top_0().left_0()),
    )
}

pub(crate) fn item_tile(brand: TileBrand, big: bool, t: Theme) -> Div {
    item_tile_sized(brand, if big { 64. } else { 40. }, t)
}

pub(crate) fn kettu_fox_icon(size: f32) -> gpui::Img {
    use std::sync::{Arc, LazyLock};
    static FOX: LazyLock<Arc<gpui::Image>> = LazyLock::new(|| {
        Arc::new(gpui::Image::from_bytes(
            gpui::ImageFormat::Svg,
            include_bytes!(concat!(env!("OUT_DIR"), "/board-fox.svg")).to_vec(),
        ))
    });
    gpui::img(FOX.clone())
        .size(px(size))
        .rounded(px((size * 0.25).clamp(3., 16.)))
        .flex_none()
}

pub(crate) fn tile_accent_color(brand: TileBrand, t: Theme) -> Hsla {
    match brand {
        TileBrand::GitHub => t.c("tile-slate"),
        TileBrand::GitLab => t.c("brand-gitlab"),
        TileBrand::Figma => t.c("tile-pink"),
        TileBrand::RemoteDesktop => t.c("tile-sky"),
        TileBrand::Telegram => t.c("tile-sky"),
        TileBrand::Notion => t.c("tile-slate"),
        TileBrand::Feishu => t.c("tile-cyan"),
        TileBrand::Linear => t.c("brand-linear"),
        TileBrand::Playwright => t.c("tile-emerald"),
        TileBrand::Sentry => t.c("tile-violet"),
        TileBrand::Stripe => t.c("brand-stripe"),
        TileBrand::Chrome => t.c("tile-sky"),
        TileBrand::Vercel => t.c("tile-slate"),
        TileBrand::DesignTeal => t.c("tile-cyan"),
        TileBrand::WorkflowTeal => t.c("tile-teal"),
        TileBrand::ReviewViolet => t.c("tile-violet"),
        TileBrand::ThemePaper | TileBrand::ThemeDefault => t.c("tile-pink"),
        TileBrand::Kettu => t.c("send"),
    }
}

pub(crate) fn tile_watermark_svg(brand: TileBrand, size: f32, color: Hsla) -> gpui::AnyElement {
    match brand {
        TileBrand::GitHub => brand_svg(SVG_GITHUB, size, color).into_any_element(),
        TileBrand::GitLab => brand_svg(SVG_GITLAB, size, color).into_any_element(),
        TileBrand::Linear => brand_svg(SVG_LINEAR, size, color).into_any_element(),
        TileBrand::Notion => brand_svg(SVG_NOTION, size, color).into_any_element(),
        TileBrand::Playwright => brand_svg(SVG_PLAYWRIGHT, size, color).into_any_element(),
        TileBrand::Sentry => brand_svg(SVG_SENTRY, size, color).into_any_element(),
        TileBrand::Stripe => brand_svg(SVG_STRIPE, size, color).into_any_element(),
        TileBrand::Vercel => brand_svg(SVG_VERCEL, size, color).into_any_element(),
        TileBrand::Telegram => brand_svg(SVG_TELEGRAM, size, color).into_any_element(),
        TileBrand::RemoteDesktop => icon("ComputerIcon", size, color).into_any_element(),
        TileBrand::Figma => icon("PaintBrush01Icon", size, color).into_any_element(),
        TileBrand::Feishu => icon("Message01Icon", size, color).into_any_element(),
        TileBrand::Chrome => icon("BrowserIcon", size, color).into_any_element(),
        TileBrand::DesignTeal => icon("Edit02Icon", size, color).into_any_element(),
        TileBrand::WorkflowTeal => icon("Flowchart01Icon", size, color).into_any_element(),
        TileBrand::ReviewViolet => icon("Doc01Icon", size, color).into_any_element(),
        TileBrand::ThemePaper | TileBrand::ThemeDefault => {
            icon("PaintBoardIcon", size, color).into_any_element()
        }
        TileBrand::Kettu => icon("PlugSocketIcon", size, color).into_any_element(),
    }
}

pub(crate) fn item_tile_sized(brand: TileBrand, box_sz: f32, t: Theme) -> Div {
    let radius = (box_sz * 0.25).clamp(8., 17.);
    let mark_sz = (box_sz * 0.52).clamp(15., 34.);
    let big = box_sz >= 56.;

    let base = row()
        .flex_none()
        .w(px(box_sz))
        .h(px(box_sz))
        .rounded(px(radius))
        .overflow_hidden()
        .justify_center();

    match brand {
        TileBrand::RemoteDesktop => base.bg(t.c("shell-ink")).child(brand_layers(
            REMOTE_DESKTOP_LAYERS,
            (box_sz * 0.62).clamp(18., 40.),
            t,
        )),
        TileBrand::Figma => base
            .bg(t.c("shell-card"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(brand_layers(FIGMA_LAYERS, mark_sz, t)),
        TileBrand::GitLab => base
            .bg(t.c("shell-card"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(brand_svg(SVG_GITLAB, mark_sz, t.c("brand-gitlab"))),
        TileBrand::GitHub => base
            .bg(t.c("brand-github"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(brand_svg(SVG_GITHUB, mark_sz, t.c("brand-tile-ink"))),
        TileBrand::Telegram => base
            .bg(t.c("tile-sky"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(brand_svg(SVG_TELEGRAM, mark_sz, t.c("tile-ink"))),
        TileBrand::WorkflowTeal => base
            .bg(t.c("tile-teal"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(icon("Flowchart01Icon", mark_sz, t.c("tile-ink"))),
        // Paper theme preview.
        TileBrand::ThemePaper => {
            let pad = if big { 6. } else { 4. };
            let side_w = if big { 13. } else { 8. };
            let bar_h = if big { 3. } else { 2. };
            let btn_w = if big { 14. } else { 9. };
            let btn_h = if big { 5. } else { 3.5 };
            base.bg(t.c("bot-figure-paper-2"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .p(px(pad))
                .gap(px(if big { 4. } else { 3. }))
                .child(
                    col()
                        .w(px(side_w))
                        .h_full()
                        .pt(px(2.))
                        .gap(px(if big { 3. } else { 2. }))
                        .child(
                            div()
                                .w_full()
                                .h(px(bar_h))
                                .rounded(px(2.))
                                .bg(t.c("bot-figure-ink").opacity(0.42)),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(px(bar_h + 1.5))
                                .rounded(px(2.))
                                .bg(t.c("bot-figure-paper")),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(px(bar_h))
                                .rounded(px(2.))
                                .bg(t.c("bot-figure-ink").opacity(0.28)),
                        ),
                )
                .child(
                    col()
                        .flex_1()
                        .h_full()
                        .p(px(if big { 5. } else { 3.5 }))
                        .gap(px(if big { 3.5 } else { 2.5 }))
                        .rounded(px(if big { 6. } else { 4. }))
                        .bg(t.c("bot-figure-paper"))
                        .child(
                            div()
                                .w(px(if big { 22. } else { 14. }))
                                .h(px(bar_h + 0.5))
                                .rounded(px(1.5))
                                .bg(t.c("bot-figure-ink").opacity(0.8)),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(px(bar_h))
                                .rounded(px(1.5))
                                .bg(t.c("bot-figure-ink").opacity(0.24)),
                        )
                        .child(
                            div()
                                .w(px(if big { 18. } else { 11. }))
                                .h(px(bar_h))
                                .rounded(px(1.5))
                                .bg(t.c("bot-figure-ink").opacity(0.24)),
                        )
                        .child(
                            row().mt_auto().justify_end().child(
                                div()
                                    .w(px(btn_w))
                                    .h(px(btn_h))
                                    .rounded(px(999.))
                                    .bg(t.c("control-on")),
                            ),
                        ),
                )
        }
        TileBrand::Notion => base
            .bg(t.c("shell-card"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(brand_svg(SVG_NOTION, mark_sz * 0.9, t.c("shell-ink"))),
        TileBrand::Feishu => {
            let sz = mark_sz * 1.05;
            base.bg(t.c("shell-card"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(
                    div()
                        .relative()
                        .w(px(sz))
                        .h(px(sz))
                        .child(
                            brand_svg(SVG_FEISHU_CYAN, sz, t.c("brand-tencent-cyan"))
                                .absolute()
                                .top_0()
                                .left_0(),
                        )
                        .child(
                            brand_svg(SVG_FEISHU_BLUE, sz, t.c("brand-tencent-blue"))
                                .absolute()
                                .top_0()
                                .left_0(),
                        ),
                )
        }
        TileBrand::Linear => base
            .bg(t.c("brand-linear"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(brand_svg(SVG_LINEAR, mark_sz * 0.9, t.c("brand-tile-ink"))),
        TileBrand::Playwright => base
            .bg(t.c("shell-card"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(brand_svg(
                SVG_PLAYWRIGHT,
                mark_sz * 1.1,
                t.c("brand-playwright"),
            )),
        TileBrand::Sentry => base
            .bg(t.c("brand-sentry"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(brand_svg(SVG_SENTRY, mark_sz, t.c("brand-tile-ink"))),
        TileBrand::Stripe => base
            .bg(t.c("brand-stripe"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(brand_svg(SVG_STRIPE, mark_sz * 0.95, t.c("brand-tile-ink"))),
        TileBrand::Chrome => {
            let sz = mark_sz * 1.05;
            base.bg(t.c("shell-card"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(
                    div()
                        .relative()
                        .w(px(sz))
                        .h(px(sz))
                        .child(
                            brand_svg(SVG_CHROME_GREEN, sz, t.c("brand-chrome-green"))
                                .absolute()
                                .top_0()
                                .left_0(),
                        )
                        .child(
                            brand_svg(SVG_CHROME_YELLOW, sz, t.c("brand-chrome-yellow"))
                                .absolute()
                                .top_0()
                                .left_0(),
                        )
                        .child(
                            brand_svg(SVG_CHROME_RED, sz, t.c("brand-chrome-red"))
                                .absolute()
                                .top_0()
                                .left_0(),
                        )
                        .child(
                            brand_svg(SVG_CHROME_RING, sz, t.c("brand-chrome-ring"))
                                .absolute()
                                .top_0()
                                .left_0(),
                        )
                        .child(
                            brand_svg(SVG_CHROME_BLUE, sz, t.c("brand-chrome-blue"))
                                .absolute()
                                .top_0()
                                .left_0(),
                        ),
                )
        }
        TileBrand::Vercel => base
            .bg(t.c("brand-vercel"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(brand_svg(SVG_VERCEL, mark_sz * 0.8, t.c("brand-tile-ink"))),
        TileBrand::DesignTeal => base
            .bg(t.c("tile-cyan"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(icon("Edit02Icon", mark_sz, t.c("tile-ink"))),
        TileBrand::ReviewViolet => base
            .bg(t.c("tile-violet"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(icon("SparklesIcon", mark_sz, t.c("tile-ink"))),
        TileBrand::ThemeDefault => base
            .bg(t.c("control-on-tint"))
            .border_1()
            .border_color(t.c("border-default"))
            .child(icon("PaintBoardIcon", mark_sz, t.c("control-on"))),
        TileBrand::Kettu => base
            .bg(t.c("send"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(icon("PlugSocketIcon", mark_sz, t.c("on-fill"))),
    }
}

pub(crate) fn agent_display_name(mark: &str) -> &'static str {
    match mark {
        "ClaudeMark" => "Claude Code",
        "CodexMark" => "Codex",
        "OpenCodeMark" => "OpenCode",
        _ => "Agent",
    }
}
